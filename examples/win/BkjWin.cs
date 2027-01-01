// Pure C# 5 (.NET Framework 4.0 csc.exe) Windows UIA observation & guarded interaction helper.
// Step 6-7: window listing, HWND+PID pinning, status, UIA snapshot, single-window capture,
// UIA-first click, bounds-guarded click-xy, IME-safe Unicode fill/type, window-scoped keys, WM_CLOSE.

using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Drawing;
using System.Drawing.Imaging;
using System.Globalization;
using System.IO;
using System.Runtime.InteropServices;
using System.Text;
using System.Threading;
using System.Web.Script.Serialization;
using System.Windows;
using System.Windows.Automation;

namespace BkjWinApp
{
    internal static class Program
    {
        private const int DWMWA_CLOAKED = 14;
        private const uint PW_RENDERFULLCONTENT = 2;
        private const int SW_RESTORE = 9;
        private const uint WM_CLOSE = 0x0010;

        private const int SM_XVIRTUALSCREEN = 76;
        private const int SM_YVIRTUALSCREEN = 77;
        private const int SM_CXVIRTUALSCREEN = 78;
        private const int SM_CYVIRTUALSCREEN = 79;

        private const uint INPUT_MOUSE = 0;
        private const uint INPUT_KEYBOARD = 1;

        private const uint MOUSEEVENTF_MOVE = 0x0001;
        private const uint MOUSEEVENTF_LEFTDOWN = 0x0002;
        private const uint MOUSEEVENTF_LEFTUP = 0x0004;
        private const uint MOUSEEVENTF_RIGHTDOWN = 0x0008;
        private const uint MOUSEEVENTF_RIGHTUP = 0x0010;
        private const uint MOUSEEVENTF_VIRTUALDESK = 0x4000;
        private const uint MOUSEEVENTF_ABSOLUTE = 0x8000;

        private const uint KEYEVENTF_EXTENDEDKEY = 0x0001;
        private const uint KEYEVENTF_KEYUP = 0x0002;
        private const uint KEYEVENTF_UNICODE = 0x0004;
        private const uint MAPVK_VK_TO_VSC = 0;

        private const int KEY_FRAME_HOLD_MS = 35;
        private const int MOUSE_HOVER_MS = 16;
        private const int MOUSE_HOLD_MS = 35;
        private const int DEFAULT_SHOT_LONG_EDGE = 1600;
        private const int MIN_SHOT_LONG_EDGE = 320;
        private const int SOFT_SHOT_BYTES = 800 * 1024;
        private const int MAX_SHOT_BYTES = 4 * 1024 * 1024;
        private const int MAX_REPEAT_COUNT = 30;
        private const int MIN_REPEAT_DELAY_MS = 50;
        private const int MAX_REPEAT_DELAY_MS = 2000;
        private const int DEFAULT_REPEAT_DELAY_MS = 150;

        private const ushort VK_BACK = 0x08;
        private const ushort VK_TAB = 0x09;
        private const ushort VK_RETURN = 0x0D;
        private const ushort VK_SHIFT = 0x10;
        private const ushort VK_CONTROL = 0x11;
        private const ushort VK_MENU = 0x12; // Alt
        private const ushort VK_ESCAPE = 0x1B;
        private const ushort VK_SPACE = 0x20;
        private const ushort VK_PRIOR = 0x21; // PageUp
        private const ushort VK_NEXT = 0x22;  // PageDown
        private const ushort VK_END = 0x23;
        private const ushort VK_HOME = 0x24;
        private const ushort VK_LEFT = 0x25;
        private const ushort VK_UP = 0x26;
        private const ushort VK_RIGHT = 0x27;
        private const ushort VK_DOWN = 0x28;
        private const ushort VK_INSERT = 0x2D;
        private const ushort VK_DELETE = 0x2E;

        private const int DEFAULT_SNAP_DEPTH = 8;
        private const int MAX_SNAP_DEPTH = 20;
        private const int MAX_SNAP_REFS = 120;

        [StructLayout(LayoutKind.Sequential)]
        private struct RECT
        {
            public int Left;
            public int Top;
            public int Right;
            public int Bottom;
        }

        [StructLayout(LayoutKind.Sequential)]
        private struct INPUT
        {
            public uint type;
            public InputUnion u;
        }

        [StructLayout(LayoutKind.Explicit)]
        private struct InputUnion
        {
            [FieldOffset(0)] public MOUSEINPUT mi;
            [FieldOffset(0)] public KEYBDINPUT ki;
            [FieldOffset(0)] public HARDWAREINPUT hi;
        }

        [StructLayout(LayoutKind.Sequential)]
        private struct MOUSEINPUT
        {
            public int dx;
            public int dy;
            public uint mouseData;
            public uint dwFlags;
            public uint time;
            public IntPtr dwExtraInfo;
        }

        [StructLayout(LayoutKind.Sequential)]
        private struct KEYBDINPUT
        {
            public ushort wVk;
            public ushort wScan;
            public uint dwFlags;
            public uint time;
            public IntPtr dwExtraInfo;
        }

        [StructLayout(LayoutKind.Sequential)]
        private struct HARDWAREINPUT
        {
            public uint uMsg;
            public ushort wParamL;
            public ushort wParamH;
        }

        private delegate bool EnumWindowsProc(IntPtr hWnd, IntPtr lParam);

        [DllImport("user32.dll")]
        private static extern bool SetProcessDpiAwarenessContext(IntPtr value);

        [DllImport("user32.dll")]
        private static extern bool SetProcessDPIAware();

        [DllImport("user32.dll")]
        private static extern bool EnumWindows(EnumWindowsProc lpEnumFunc, IntPtr lParam);

        [DllImport("user32.dll")]
        private static extern bool IsWindow(IntPtr hWnd);

        [DllImport("user32.dll")]
        private static extern bool IsWindowVisible(IntPtr hWnd);

        [DllImport("user32.dll")]
        private static extern bool IsIconic(IntPtr hWnd);

        [DllImport("user32.dll")]
        private static extern IntPtr GetForegroundWindow();

        [DllImport("user32.dll")]
        private static extern bool SetForegroundWindow(IntPtr hWnd);

        [DllImport("user32.dll")]
        private static extern bool BringWindowToTop(IntPtr hWnd);

        [DllImport("user32.dll")]
        private static extern bool ShowWindow(IntPtr hWnd, int nCmdShow);

        [DllImport("user32.dll")]
        private static extern bool AttachThreadInput(uint idAttach, uint idAttachTo, bool fAttach);

        [DllImport("kernel32.dll")]
        private static extern uint GetCurrentThreadId();

        [DllImport("user32.dll")]
        private static extern bool GetWindowRect(IntPtr hWnd, out RECT lpRect);

        [DllImport("user32.dll", CharSet = CharSet.Unicode)]
        private static extern int GetWindowText(IntPtr hWnd, StringBuilder lpString, int nMaxCount);

        [DllImport("user32.dll", CharSet = CharSet.Unicode)]
        private static extern int GetWindowTextLength(IntPtr hWnd);

        [DllImport("user32.dll")]
        private static extern uint GetWindowThreadProcessId(IntPtr hWnd, out uint lpdwProcessId);

        [DllImport("user32.dll")]
        private static extern bool PrintWindow(IntPtr hWnd, IntPtr hdcBlt, uint nFlags);

        [DllImport("user32.dll")]
        private static extern int GetSystemMetrics(int nIndex);

        [DllImport("user32.dll", SetLastError = true)]
        private static extern uint SendInput(uint nInputs, INPUT[] pInputs, int cbSize);

        [DllImport("user32.dll")]
        private static extern uint MapVirtualKey(uint uCode, uint uMapType);

        [DllImport("user32.dll", SetLastError = true)]
        private static extern bool PostMessage(IntPtr hWnd, uint msg, IntPtr wParam, IntPtr lParam);

        [DllImport("dwmapi.dll")]
        private static extern int DwmGetWindowAttribute(IntPtr hwnd, int dwAttribute, out int pvAttribute, int cbAttribute);

        private sealed class WindowInfo
        {
            public IntPtr Hwnd;
            public uint Pid;
            public string ProcessName;
            public string Title;
            public int X;
            public int Y;
            public int W;
            public int H;
            public bool Minimized;
        }

        private sealed class RefEntry
        {
            public string RefId;
            public int[] RuntimeId;
            public string ControlType;
            public string Name;
            public bool IsPassword;
            public int RelX;
            public int RelY;
            public int W;
            public int H;
            public int X;
            public int Y;
        }

        private sealed class KeySpec
        {
            public List<ushort> Modifiers;
            public ushort Vk;
            public bool Extended;
        }

        private static string _stateDir;

        [STAThread]
        public static int Main(string[] args)
        {
            Console.OutputEncoding = new UTF8Encoding(false);
            Console.Out.NewLine = "\n";
            Console.Error.NewLine = "\n";
            EnablePerMonitorDpiV2();

            _stateDir = Path.Combine(
                Environment.GetFolderPath(Environment.SpecialFolder.UserProfile),
                ".baekji-win");

            List<string> pos = new List<string>();
            for (int i = 0; i < args.Length; i++)
            {
                if (args[i] == "--state-dir" && i + 1 < args.Length)
                {
                    _stateDir = args[++i];
                }
                else
                {
                    pos.Add(args[i]);
                }
            }

            if (pos.Count == 0)
            {
                Console.Error.WriteLine("bkj-win: missing subcommand (windows|target|status|snap|shot|focus|click|click-xy|fill|type|keys|close)");
                return 1;
            }

            string cmd = pos[0];
            List<string> rest = new List<string>();
            for (int i = 1; i < pos.Count; i++)
            {
                rest.Add(pos[i]);
            }

            try
            {
                if (cmd == "windows") return CmdWindows(rest);
                if (cmd == "target") return CmdTarget(rest);
                if (cmd == "status") return CmdStatus(rest);
                if (cmd == "snap") return CmdSnap(rest);
                if (cmd == "shot") return CmdShot(rest);
                if (cmd == "focus") return CmdFocus(rest);
                if (cmd == "click") return CmdClick(rest);
                if (cmd == "click-xy") return CmdClickXy(rest);
                if (cmd == "fill") return CmdFill(rest);
                if (cmd == "type") return CmdType(rest);
                if (cmd == "keys") return CmdKeys(rest);
                if (cmd == "close") return CmdClose(rest);

                Console.Error.WriteLine(String.Format("bkj-win: unknown command '{0}'", cmd));
                return 1;
            }
            catch (Exception ex)
            {
                Console.Error.WriteLine(String.Format("bkj-win: {0}", ex.Message));
                return 1;
            }
        }

        private static void EnablePerMonitorDpiV2()
        {
            try
            {
                if (!SetProcessDpiAwarenessContext(new IntPtr(-4)))
                {
                    SetProcessDPIAware();
                }
            }
            catch
            {
                try { SetProcessDPIAware(); } catch { }
            }
        }

        private static string FormatHwnd(IntPtr hwnd)
        {
            return String.Format("0x{0:X8}", hwnd.ToInt64());
        }

        private static bool TryParseHwnd(string raw, out IntPtr hwnd)
        {
            hwnd = IntPtr.Zero;
            if (String.IsNullOrEmpty(raw))
            {
                return false;
            }
            string s = raw.Trim();
            long val;
            if (s.StartsWith("0x", StringComparison.OrdinalIgnoreCase))
            {
                if (long.TryParse(s.Substring(2), NumberStyles.HexNumber, CultureInfo.InvariantCulture, out val) && val > 0)
                {
                    hwnd = new IntPtr(val);
                    return true;
                }
            }
            return false;
        }

        private static bool IsWindowCloaked(IntPtr hwnd)
        {
            try
            {
                int cloaked = 0;
                int hr = DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED, out cloaked, Marshal.SizeOf(typeof(int)));
                return hr == 0 && cloaked != 0;
            }
            catch
            {
                return false;
            }
        }

        private static string ReadWindowTitle(IntPtr hwnd)
        {
            int len = GetWindowTextLength(hwnd);
            if (len <= 0)
            {
                return "";
            }
            StringBuilder sb = new StringBuilder(len + 1);
            GetWindowText(hwnd, sb, sb.Capacity);
            return sb.ToString();
        }

        private static string ReadProcessName(uint pid)
        {
            try
            {
                using (Process p = Process.GetProcessById((int)pid))
                {
                    return p.ProcessName;
                }
            }
            catch
            {
                return "unknown";
            }
        }

        private static WindowInfo InspectWindow(IntPtr hwnd)
        {
            RECT r;
            if (!GetWindowRect(hwnd, out r))
            {
                return null;
            }
            uint pid;
            GetWindowThreadProcessId(hwnd, out pid);
            WindowInfo info = new WindowInfo();
            info.Hwnd = hwnd;
            info.Pid = pid;
            info.ProcessName = ReadProcessName(pid);
            info.Title = SanitizeOneLine(ReadWindowTitle(hwnd), 120);
            info.X = r.Left;
            info.Y = r.Top;
            info.W = r.Right - r.Left;
            info.H = r.Bottom - r.Top;
            info.Minimized = IsIconic(hwnd);
            return info;
        }

        private static bool IsCloakedUwpShellHost(string procName)
        {
            if (String.IsNullOrEmpty(procName)) return false;
            string p = procName.ToLowerInvariant();
            return p == "applicationframehost"
                || p == "textinputhost"
                || p == "searchhost"
                || p == "startmenuexperiencehost"
                || p == "shellexperiencehost"
                || p == "lockapp"
                || p == "systemsettings"
                || p == "widgets"
                || p == "widgetboard";
        }

        private static List<WindowInfo> EnumVisibleWindows()
        {
            List<WindowInfo> list = new List<WindowInfo>();
            EnumWindows(delegate(IntPtr hwnd, IntPtr lParam)
            {
                if (!IsWindowVisible(hwnd)) return true;
                WindowInfo info = InspectWindow(hwnd);
                if (info == null || info.Minimized || info.W < 40 || info.H < 20) return true;
                if (IsWindowCloaked(hwnd) && IsCloakedUwpShellHost(info.ProcessName)) return true;
                if (String.IsNullOrEmpty(info.Title)) return true;
                if (String.Equals(info.ProcessName, "explorer", StringComparison.OrdinalIgnoreCase)
                    && String.Equals(info.Title, "Program Manager", StringComparison.OrdinalIgnoreCase))
                {
                    return true;
                }
                list.Add(info);
                return true;
            }, IntPtr.Zero);
            return list;
        }

        private static List<WindowInfo> EnumWindowsByPidOrProc(uint? filterPid, string filterProc)
        {
            List<WindowInfo> exact = new List<WindowInfo>();
            List<WindowInfo> partial = new List<WindowInfo>();
            string normProc = null;
            if (!String.IsNullOrEmpty(filterProc))
            {
                normProc = filterProc.Trim();
                if (normProc.EndsWith(".exe", StringComparison.OrdinalIgnoreCase))
                {
                    normProc = normProc.Substring(0, normProc.Length - 4);
                }
            }

            EnumWindows(delegate(IntPtr hwnd, IntPtr lParam)
            {
                if (!IsWindowVisible(hwnd)) return true;
                WindowInfo info = InspectWindow(hwnd);
                if (info == null || info.W < 40 || info.H < 20) return true;
                if (IsWindowCloaked(hwnd) && IsCloakedUwpShellHost(info.ProcessName)) return true;

                if (filterPid.HasValue)
                {
                    if (info.Pid == filterPid.Value) exact.Add(info);
                    return true;
                }

                if (!String.IsNullOrEmpty(normProc))
                {
                    if (String.Equals(info.ProcessName, normProc, StringComparison.OrdinalIgnoreCase))
                    {
                        exact.Add(info);
                    }
                    else if (info.ProcessName.IndexOf(normProc, StringComparison.OrdinalIgnoreCase) >= 0)
                    {
                        partial.Add(info);
                    }
                }
                return true;
            }, IntPtr.Zero);

            return exact.Count > 0 ? exact : partial;
        }

        private static string FormatWindowLine(WindowInfo w)
        {
            return String.Format(
                "{0} | pid={1} | {2} | {3} | {4},{5} {6}x{7}",
                FormatHwnd(w.Hwnd),
                w.Pid,
                w.ProcessName,
                w.Title,
                w.X,
                w.Y,
                w.W,
                w.H);
        }

        private static int CmdWindows(List<string> args)
        {
            if (args.Count > 0)
            {
                Console.Error.WriteLine("bkj-win: usage: bkj-win windows");
                return 1;
            }
            List<WindowInfo> list = EnumVisibleWindows();
            if (list.Count == 0)
            {
                Console.WriteLine("No visible top-level windows found.");
                return 0;
            }
            for (int i = 0; i < list.Count; i++)
            {
                Console.WriteLine(FormatWindowLine(list[i]));
            }
            return 0;
        }

        private static string TargetFilePath()
        {
            return Path.Combine(_stateDir, "target.json");
        }

        private static string RefsFilePath()
        {
            return Path.Combine(_stateDir, "refs.json");
        }

        private static void WriteJsonFile(string path, object obj)
        {
            Directory.CreateDirectory(_stateDir);
            JavaScriptSerializer ser = new JavaScriptSerializer();
            ser.MaxJsonLength = 16 * 1024 * 1024;
            File.WriteAllText(path, ser.Serialize(obj), new UTF8Encoding(false));
        }

        private static Dictionary<string, object> ReadJsonDict(string path)
        {
            if (!File.Exists(path))
            {
                return null;
            }
            string raw = File.ReadAllText(path, Encoding.UTF8);
            JavaScriptSerializer ser = new JavaScriptSerializer();
            ser.MaxJsonLength = 16 * 1024 * 1024;
            return ser.Deserialize<Dictionary<string, object>>(raw);
        }

        private static int CmdTarget(List<string> args)
        {
            if (args.Count == 0)
            {
                Console.Error.WriteLine("bkj-win: usage: bkj-win target <0xHWND|pid:<pid>|proc:<name>|title-substr>");
                return 1;
            }

            string query = String.Join(" ", args.ToArray()).Trim();
            WindowInfo chosen = null;
            IntPtr parsedHwnd;

            if (TryParseHwnd(query, out parsedHwnd))
            {
                if (!IsWindow(parsedHwnd))
                {
                    Console.Error.WriteLine(String.Format("bkj-win: window handle not valid: {0}", query));
                    return 1;
                }
                chosen = InspectWindow(parsedHwnd);
                if (chosen == null)
                {
                    Console.Error.WriteLine(String.Format("bkj-win: failed to inspect window {0}", query));
                    return 1;
                }
            }
            else if (query.StartsWith("pid:", StringComparison.OrdinalIgnoreCase))
            {
                uint pidVal;
                string rawPid = query.Substring(4).Trim();
                if (!uint.TryParse(rawPid, NumberStyles.Integer, CultureInfo.InvariantCulture, out pidVal) || pidVal == 0)
                {
                    Console.Error.WriteLine(String.Format("bkj-win: invalid pid selector '{0}' (expected pid:<number>)", query));
                    return 1;
                }
                List<WindowInfo> matches = EnumWindowsByPidOrProc(pidVal, null);
                if (matches.Count == 0)
                {
                    Console.Error.WriteLine(String.Format("bkj-win: no visible top-level window found for pid={0}", pidVal));
                    return 1;
                }
                if (matches.Count > 1)
                {
                    Console.Error.WriteLine(String.Format("bkj-win: multiple windows found for pid={0}. Specify exact 0xHWND:", pidVal));
                    for (int i = 0; i < matches.Count; i++) Console.Error.WriteLine("  " + FormatWindowLine(matches[i]));
                    return 1;
                }
                chosen = matches[0];
            }
            else if (query.StartsWith("proc:", StringComparison.OrdinalIgnoreCase))
            {
                string rawProc = query.Substring(5).Trim();
                if (String.IsNullOrEmpty(rawProc))
                {
                    Console.Error.WriteLine("bkj-win: proc: selector requires a process name (e.g. proc:Notepad)");
                    return 1;
                }
                List<WindowInfo> matches = EnumWindowsByPidOrProc(null, rawProc);
                if (matches.Count == 0)
                {
                    Console.Error.WriteLine(String.Format("bkj-win: no visible top-level window found for proc '{0}' (run: bkj-win windows)", rawProc));
                    return 1;
                }
                if (matches.Count > 1)
                {
                    Console.Error.WriteLine(String.Format("bkj-win: multiple windows match proc '{0}'. Specify exact 0xHWND or pid:<pid>:", rawProc));
                    for (int i = 0; i < matches.Count; i++) Console.Error.WriteLine("  " + FormatWindowLine(matches[i]));
                    return 1;
                }
                chosen = matches[0];
            }
            else
            {
                List<WindowInfo> all = EnumVisibleWindows();
                List<WindowInfo> matches = new List<WindowInfo>();
                for (int i = 0; i < all.Count; i++)
                {
                    if (all[i].Title.IndexOf(query, StringComparison.OrdinalIgnoreCase) >= 0)
                    {
                        matches.Add(all[i]);
                    }
                }

                if (matches.Count == 0)
                {
                    Console.Error.WriteLine(String.Format("bkj-win: no visible window title matches '{0}' (run: bkj-win windows, or use proc:<name> / pid:<pid>)", query));
                    return 1;
                }
                if (matches.Count > 1)
                {
                    Console.Error.WriteLine(String.Format("bkj-win: multiple windows match '{0}'. Specify a more specific title or exact 0xHWND:", query));
                    for (int i = 0; i < matches.Count; i++)
                    {
                        Console.Error.WriteLine("  " + FormatWindowLine(matches[i]));
                    }
                    return 1;
                }
                chosen = matches[0];
            }

            Dictionary<string, object> payload = new Dictionary<string, object>();
            payload["hwnd"] = FormatHwnd(chosen.Hwnd);
            payload["pid"] = (int)chosen.Pid;
            payload["process"] = chosen.ProcessName;
            payload["title"] = chosen.Title;
            WriteJsonFile(TargetFilePath(), payload);

            Console.WriteLine("Pinned target: " + FormatWindowLine(chosen));
            return 0;
        }

        // Verifies BOTH IsWindow(hwnd) and live PID == saved PID to prevent OS HWND reuse bugs.
        private static bool LoadPinnedTarget(out IntPtr hwnd, out uint savedPid, out string savedProcess, out string savedTitle, out string err)
        {
            hwnd = IntPtr.Zero;
            savedPid = 0;
            savedProcess = "";
            savedTitle = "";
            err = null;

            Dictionary<string, object> dict = ReadJsonDict(TargetFilePath());
            if (dict == null || !dict.ContainsKey("hwnd") || !dict.ContainsKey("pid"))
            {
                err = "no target window pinned (run: bkj-win windows && bkj-win target <0xHWND|title>)";
                return false;
            }

            string hwndStr = Convert.ToString(dict["hwnd"], CultureInfo.InvariantCulture);
            try
            {
                savedPid = Convert.ToUInt32(dict["pid"], CultureInfo.InvariantCulture);
            }
            catch
            {
                err = "corrupted pid in target.json; re-pin via bkj-win target";
                return false;
            }

            if (dict.ContainsKey("process") && dict["process"] != null)
            {
                savedProcess = Convert.ToString(dict["process"], CultureInfo.InvariantCulture);
            }
            if (dict.ContainsKey("title") && dict["title"] != null)
            {
                savedTitle = Convert.ToString(dict["title"], CultureInfo.InvariantCulture);
            }

            if (!TryParseHwnd(hwndStr, out hwnd) || !IsWindow(hwnd))
            {
                err = String.Format("pinned target {0} (pid={1}, {2} | {3}) is no longer valid/open",
                    hwndStr, savedPid, savedProcess, savedTitle);
                return false;
            }

            uint livePid;
            GetWindowThreadProcessId(hwnd, out livePid);
            if (livePid == 0 || livePid != savedPid)
            {
                err = String.Format("pinned HWND {0} PID mismatch (saved pid={1}, live pid={2}); HWND was reused — re-pin via bkj-win target",
                    hwndStr, savedPid, livePid);
                return false;
            }

            return true;
        }

        private static bool EnsureForeground(IntPtr hwnd, out string err)
        {
            err = null;
            if (IsIconic(hwnd))
            {
                ShowWindow(hwnd, SW_RESTORE);
                Thread.Sleep(80);
            }

            if (GetForegroundWindow() == hwnd)
            {
                return true;
            }

            SetForegroundWindow(hwnd);
            BringWindowToTop(hwnd);
            Thread.Sleep(50);
            if (GetForegroundWindow() == hwnd)
            {
                return true;
            }

            // Fallback: attach to current foreground window thread briefly so Windows allows foreground handoff.
            IntPtr fg = GetForegroundWindow();
            uint curThread = GetCurrentThreadId();
            uint fgPid;
            uint fgThread = (fg != IntPtr.Zero) ? GetWindowThreadProcessId(fg, out fgPid) : 0;
            uint targetPid;
            uint targetThread = GetWindowThreadProcessId(hwnd, out targetPid);

            bool attachedFg = false;
            bool attachedTarget = false;
            try
            {
                if (fgThread != 0 && fgThread != curThread)
                {
                    attachedFg = AttachThreadInput(curThread, fgThread, true);
                }
                if (targetThread != 0 && targetThread != curThread && targetThread != fgThread)
                {
                    attachedTarget = AttachThreadInput(curThread, targetThread, true);
                }
                BringWindowToTop(hwnd);
                SetForegroundWindow(hwnd);
            }
            finally
            {
                if (attachedTarget) AttachThreadInput(curThread, targetThread, false);
                if (attachedFg) AttachThreadInput(curThread, fgThread, false);
            }

            for (int i = 0; i < 6; i++)
            {
                if (GetForegroundWindow() == hwnd)
                {
                    return true;
                }
                Thread.Sleep(40);
            }

            err = String.Format("failed to bring pinned window {0} to foreground (current foreground={1})",
                FormatHwnd(hwnd), FormatHwnd(GetForegroundWindow()));
            return false;
        }

        private static int CmdStatus(List<string> args)
        {
            if (args.Count > 0)
            {
                Console.Error.WriteLine("bkj-win: usage: bkj-win status");
                return 1;
            }

            IntPtr hwnd;
            uint savedPid;
            string savedProc;
            string savedTitle;
            string err;
            if (!LoadPinnedTarget(out hwnd, out savedPid, out savedProc, out savedTitle, out err))
            {
                Console.Error.WriteLine("bkj-win: " + err);
                return 1;
            }

            WindowInfo live = InspectWindow(hwnd);
            if (live == null)
            {
                Console.Error.WriteLine(String.Format("bkj-win: failed to inspect pinned window {0}", FormatHwnd(hwnd)));
                return 1;
            }

            bool isForeground = (GetForegroundWindow() == hwnd);
            Console.WriteLine(String.Format(
                "Target OK: {0} | pid={1} | {2} | \"{3}\" | pos={4},{5} size={6}x{7} | foreground={8} | minimized={9}",
                FormatHwnd(live.Hwnd),
                live.Pid,
                live.ProcessName,
                live.Title,
                live.X,
                live.Y,
                live.W,
                live.H,
                isForeground ? "true" : "false",
                live.Minimized ? "true" : "false"));
            return 0;
        }

        private static int CmdFocus(List<string> args)
        {
            if (args.Count > 0)
            {
                Console.Error.WriteLine("bkj-win: usage: bkj-win focus");
                return 1;
            }

            IntPtr hwnd;
            uint savedPid;
            string savedProc;
            string savedTitle;
            string err;
            if (!LoadPinnedTarget(out hwnd, out savedPid, out savedProc, out savedTitle, out err))
            {
                Console.Error.WriteLine("bkj-win: " + err);
                return 1;
            }

            string fgErr;
            if (!EnsureForeground(hwnd, out fgErr))
            {
                Console.Error.WriteLine("bkj-win: " + fgErr);
                return 1;
            }

            WindowInfo live = InspectWindow(hwnd);
            Console.WriteLine(String.Format("Focused: {0} | pid={1} | {2} | \"{3}\"",
                FormatHwnd(hwnd), savedPid, live != null ? live.ProcessName : savedProc, live != null ? live.Title : savedTitle));
            return 0;
        }

        private static bool IsInteractiveControlType(ControlType ct)
        {
            return ct == ControlType.Button
                || ct == ControlType.Edit
                || ct == ControlType.ComboBox
                || ct == ControlType.CheckBox
                || ct == ControlType.RadioButton
                || ct == ControlType.MenuItem
                || ct == ControlType.TabItem
                || ct == ControlType.ListItem
                || ct == ControlType.TreeItem
                || ct == ControlType.Hyperlink
                || ct == ControlType.Slider
                || ct == ControlType.Spinner
                || ct == ControlType.SplitButton
                || ct == ControlType.DataItem
                || ct == ControlType.HeaderItem
                || ct == ControlType.Calendar;
        }

        private static string ShortControlTypeName(ControlType ct)
        {
            if (ct == null) return "Control";
            string p = ct.ProgrammaticName ?? "Control";
            int dot = p.LastIndexOf('.');
            return dot >= 0 && dot + 1 < p.Length ? p.Substring(dot + 1) : p;
        }

        private static string SanitizeOneLine(string s, int maxLen)
        {
            if (String.IsNullOrEmpty(s)) return "";
            StringBuilder sb = new StringBuilder(s.Length);
            bool prevSpace = false;
            for (int i = 0; i < s.Length; i++)
            {
                char ch = s[i];
                if (ch == '\r' || ch == '\n' || ch == '\t' || Char.IsWhiteSpace(ch))
                {
                    if (!prevSpace && sb.Length > 0)
                    {
                        sb.Append(' ');
                        prevSpace = true;
                    }
                }
                else if (!Char.IsControl(ch))
                {
                    sb.Append(ch);
                    prevSpace = false;
                }
            }
            string trimmed = sb.ToString().Trim();
            if (trimmed.Length > maxLen)
            {
                return trimmed.Substring(0, maxLen - 1) + "…";
            }
            return trimmed;
        }

        private static string TryReadSafeValue(AutomationElement el, bool isPassword)
        {
            if (isPassword) return null;
            try
            {
                object patObj;
                if (el.TryGetCurrentPattern(ValuePattern.Pattern, out patObj))
                {
                    ValuePattern vp = patObj as ValuePattern;
                    if (vp != null)
                    {
                        string v = vp.Current.Value;
                        if (!String.IsNullOrEmpty(v))
                        {
                            return SanitizeOneLine(v, 48);
                        }
                    }
                }
            }
            catch
            {
            }
            try
            {
                object tpObj;
                if (el.TryGetCurrentPattern(TextPattern.Pattern, out tpObj))
                {
                    TextPattern tp = tpObj as TextPattern;
                    if (tp != null && tp.DocumentRange != null)
                    {
                        string t = tp.DocumentRange.GetText(64);
                        if (!String.IsNullOrEmpty(t))
                        {
                            return SanitizeOneLine(t, 48);
                        }
                    }
                }
            }
            catch
            {
            }
            return null;
        }

        private static int CmdSnap(List<string> args)
        {
            int maxDepth = DEFAULT_SNAP_DEPTH;
            for (int i = 0; i < args.Count; i++)
            {
                if (args[i] == "--depth")
                {
                    if (i + 1 >= args.Count)
                    {
                        Console.Error.WriteLine("bkj-win: --depth requires an integer value");
                        return 1;
                    }
                    int parsed;
                    if (!int.TryParse(args[++i], NumberStyles.Integer, CultureInfo.InvariantCulture, out parsed)
                        || parsed < 1 || parsed > MAX_SNAP_DEPTH)
                    {
                        Console.Error.WriteLine(String.Format("bkj-win: invalid --depth (expected 1-{0})", MAX_SNAP_DEPTH));
                        return 1;
                    }
                    maxDepth = parsed;
                }
                else
                {
                    Console.Error.WriteLine(String.Format("bkj-win: unknown snap option '{0}' (allowed: --depth D)", args[i]));
                    return 1;
                }
            }

            IntPtr hwnd;
            uint savedPid;
            string savedProc;
            string savedTitle;
            string err;
            if (!LoadPinnedTarget(out hwnd, out savedPid, out savedProc, out savedTitle, out err))
            {
                Console.Error.WriteLine("bkj-win: " + err);
                return 1;
            }

            WindowInfo live = InspectWindow(hwnd);
            if (live == null || live.Minimized || live.W <= 0 || live.H <= 0)
            {
                Console.Error.WriteLine("bkj-win: pinned window is minimized or has zero size; restore it first");
                return 1;
            }

            AutomationElement root = AutomationElement.FromHandle(hwnd);
            if (root == null)
            {
                Console.Error.WriteLine("bkj-win: failed to obtain UIA root element for pinned window");
                return 1;
            }

            List<Dictionary<string, object>> refItems = new List<Dictionary<string, object>>();
            List<string> outputLines = new List<string>();
            bool truncated = false;
            int visited = 0;
            const int MAX_VISITED = 2000;

            TreeWalker walker = TreeWalker.ControlViewWalker;
            Stack<KeyValuePair<AutomationElement, int>> stack = new Stack<KeyValuePair<AutomationElement, int>>();
            stack.Push(new KeyValuePair<AutomationElement, int>(root, 0));

            while (stack.Count > 0)
            {
                if (refItems.Count >= MAX_SNAP_REFS || visited >= MAX_VISITED)
                {
                    truncated = true;
                    break;
                }

                KeyValuePair<AutomationElement, int> item = stack.Pop();
                AutomationElement el = item.Key;
                int depth = item.Value;
                visited++;

                if (depth > 0)
                {
                    try
                    {
                        bool offscreen = el.Current.IsOffscreen;
                        System.Windows.Rect rect = el.Current.BoundingRectangle;
                        if (!offscreen
                            && !rect.IsEmpty
                            && !double.IsInfinity(rect.Left)
                            && !double.IsInfinity(rect.Top)
                            && !double.IsInfinity(rect.Width)
                            && !double.IsInfinity(rect.Height)
                            && rect.Width >= 2.0
                            && rect.Height >= 2.0)
                        {
                            ControlType ct = el.Current.ControlType;
                            string ctName = ShortControlTypeName(ct);
                            bool isPassword = false;
                            try { isPassword = el.Current.IsPassword; } catch { }
                            string name = SanitizeOneLine(el.Current.Name, 64);
                            string val = TryReadSafeValue(el, isPassword);

                            bool include = IsInteractiveControlType(ct)
                                || isPassword
                                || !String.IsNullOrEmpty(val)
                                || (ct == ControlType.Text && !String.IsNullOrEmpty(name))
                                || (ct == ControlType.Document && !String.IsNullOrEmpty(name));

                            if (include)
                            {
                                int x = (int)Math.Round(rect.Left);
                                int y = (int)Math.Round(rect.Top);
                                int w = (int)Math.Round(rect.Width);
                                int h = (int)Math.Round(rect.Height);
                                int relX = x - live.X;
                                int relY = y - live.Y;

                                if (relX + w > 0 && relY + h > 0 && relX < live.W && relY < live.H)
                                {
                                    string refId = String.Format("@u{0}", refItems.Count + 1);
                                    int[] rid = null;
                                    try { rid = el.GetRuntimeId(); } catch { }

                                    Dictionary<string, object> entry = new Dictionary<string, object>();
                                    entry["ref"] = refId;
                                    entry["runtimeId"] = rid ?? new int[0];
                                    entry["controlType"] = ctName;
                                    entry["name"] = name;
                                    entry["isPassword"] = isPassword;
                                    entry["relX"] = relX;
                                    entry["relY"] = relY;
                                    entry["w"] = w;
                                    entry["h"] = h;
                                    entry["x"] = x;
                                    entry["y"] = y;
                                    refItems.Add(entry);

                                    StringBuilder line = new StringBuilder();
                                    line.AppendFormat("{0} [{1}] \"{2}\" (rel={3},{4} {5}x{6})",
                                        refId, ctName, name, relX, relY, w, h);
                                    if (isPassword)
                                    {
                                        line.Append(" [password]");
                                    }
                                    else if (!String.IsNullOrEmpty(val) && val != name)
                                    {
                                        line.AppendFormat(" val=\"{0}\"", val);
                                    }
                                    outputLines.Add(line.ToString());
                                }
                            }
                        }
                    }
                    catch
                    {
                    }
                }

                if (depth < maxDepth)
                {
                    try
                    {
                        List<AutomationElement> children = new List<AutomationElement>();
                        AutomationElement child = walker.GetFirstChild(el);
                        while (child != null && children.Count < 256)
                        {
                            children.Add(child);
                            child = walker.GetNextSibling(child);
                        }
                        for (int c = children.Count - 1; c >= 0; c--)
                        {
                            stack.Push(new KeyValuePair<AutomationElement, int>(children[c], depth + 1));
                        }
                    }
                    catch
                    {
                    }
                }
            }

            Dictionary<string, object> refsDoc = new Dictionary<string, object>();
            refsDoc["hwnd"] = FormatHwnd(live.Hwnd);
            refsDoc["pid"] = (int)live.Pid;
            refsDoc["process"] = live.ProcessName;
            refsDoc["title"] = live.Title;
            refsDoc["winX"] = live.X;
            refsDoc["winY"] = live.Y;
            refsDoc["winW"] = live.W;
            refsDoc["winH"] = live.H;
            refsDoc["refs"] = refItems;
            WriteJsonFile(RefsFilePath(), refsDoc);

            Console.WriteLine(String.Format(
                "[bkj-win:{0} {1} \"{2}\" {3}x{4} refs={5}{6}]",
                FormatHwnd(live.Hwnd),
                live.ProcessName,
                live.Title,
                live.W,
                live.H,
                refItems.Count,
                truncated ? " truncated" : ""));
            for (int i = 0; i < outputLines.Count; i++)
            {
                Console.WriteLine(outputLines[i]);
            }
            return 0;
        }

        private static bool LoadRefEntry(IntPtr expectedHwnd, uint expectedPid, string refId, out RefEntry entry, out string err)
        {
            entry = null;
            err = null;

            Dictionary<string, object> doc = ReadJsonDict(RefsFilePath());
            if (doc == null || !doc.ContainsKey("hwnd") || !doc.ContainsKey("pid") || !doc.ContainsKey("refs"))
            {
                err = "no snapshot refs found (run: bkj-win snap)";
                return false;
            }

            string refHwnd = Convert.ToString(doc["hwnd"], CultureInfo.InvariantCulture);
            uint refPid = 0;
            try { refPid = Convert.ToUInt32(doc["pid"], CultureInfo.InvariantCulture); } catch { }

            if (!String.Equals(refHwnd, FormatHwnd(expectedHwnd), StringComparison.OrdinalIgnoreCase) || refPid != expectedPid)
            {
                err = String.Format("refs.json belongs to {0} (pid={1}), not current pinned target {2} (pid={3}); re-run bkj-win snap",
                    refHwnd, refPid, FormatHwnd(expectedHwnd), expectedPid);
                return false;
            }

            System.Collections.ArrayList list = doc["refs"] as System.Collections.ArrayList;
            if (list == null)
            {
                err = "invalid refs array in refs.json; re-run bkj-win snap";
                return false;
            }

            string normRef = refId.StartsWith("@") ? refId : ("@" + refId);
            for (int i = 0; i < list.Count; i++)
            {
                Dictionary<string, object> item = list[i] as Dictionary<string, object>;
                if (item == null || !item.ContainsKey("ref")) continue;
                string r = Convert.ToString(item["ref"], CultureInfo.InvariantCulture);
                if (!String.Equals(r, normRef, StringComparison.OrdinalIgnoreCase)) continue;

                RefEntry e = new RefEntry();
                e.RefId = r;
                e.ControlType = item.ContainsKey("controlType") ? Convert.ToString(item["controlType"], CultureInfo.InvariantCulture) : "";
                e.Name = item.ContainsKey("name") ? Convert.ToString(item["name"], CultureInfo.InvariantCulture) : "";
                e.IsPassword = item.ContainsKey("isPassword") && Convert.ToBoolean(item["isPassword"], CultureInfo.InvariantCulture);
                e.RelX = Convert.ToInt32(item["relX"], CultureInfo.InvariantCulture);
                e.RelY = Convert.ToInt32(item["relY"], CultureInfo.InvariantCulture);
                e.W = Convert.ToInt32(item["w"], CultureInfo.InvariantCulture);
                e.H = Convert.ToInt32(item["h"], CultureInfo.InvariantCulture);
                e.X = Convert.ToInt32(item["x"], CultureInfo.InvariantCulture);
                e.Y = Convert.ToInt32(item["y"], CultureInfo.InvariantCulture);

                List<int> ridList = new List<int>();
                System.Collections.ArrayList rawRid = item.ContainsKey("runtimeId") ? item["runtimeId"] as System.Collections.ArrayList : null;
                if (rawRid != null)
                {
                    for (int k = 0; k < rawRid.Count; k++)
                    {
                        ridList.Add(Convert.ToInt32(rawRid[k], CultureInfo.InvariantCulture));
                    }
                }
                e.RuntimeId = ridList.ToArray();
                entry = e;
                return true;
            }

            err = String.Format("ref '{0}' not found in refs.json (re-run bkj-win snap)", normRef);
            return false;
        }

        private static AutomationElement FindElementByRuntimeId(IntPtr hwnd, int[] runtimeId)
        {
            if (runtimeId == null || runtimeId.Length == 0) return null;
            try
            {
                AutomationElement root = AutomationElement.FromHandle(hwnd);
                if (root == null) return null;
                PropertyCondition cond = new PropertyCondition(AutomationElement.RuntimeIdProperty, runtimeId);
                return root.FindFirst(TreeScope.Subtree, cond);
            }
            catch
            {
                return null;
            }
        }

        private static bool IsFocusedElementPassword()
        {
            try
            {
                AutomationElement focused = AutomationElement.FocusedElement;
                if (focused != null && focused.Current.IsPassword)
                {
                    return true;
                }
            }
            catch
            {
            }
            return false;
        }

        private static bool TryInvokeUiaPattern(AutomationElement el, out string patternUsed)
        {
            patternUsed = null;
            if (el == null) return false;
            try
            {
                object pat;
                if (el.TryGetCurrentPattern(InvokePattern.Pattern, out pat))
                {
                    ((InvokePattern)pat).Invoke();
                    patternUsed = "InvokePattern";
                    return true;
                }
                if (el.TryGetCurrentPattern(TogglePattern.Pattern, out pat))
                {
                    ((TogglePattern)pat).Toggle();
                    patternUsed = "TogglePattern";
                    return true;
                }
                if (el.TryGetCurrentPattern(SelectionItemPattern.Pattern, out pat))
                {
                    ((SelectionItemPattern)pat).Select();
                    patternUsed = "SelectionItemPattern";
                    return true;
                }
                if (el.TryGetCurrentPattern(ExpandCollapsePattern.Pattern, out pat))
                {
                    ExpandCollapsePattern ec = (ExpandCollapsePattern)pat;
                    if (ec.Current.ExpandCollapseState == ExpandCollapseState.Collapsed)
                    {
                        ec.Expand();
                    }
                    else
                    {
                        ec.Collapse();
                    }
                    patternUsed = "ExpandCollapsePattern";
                    return true;
                }
            }
            catch
            {
            }
            return false;
        }

        private static bool SendVirtualDeskClick(IntPtr expectedHwnd, int absX, int absY, bool rightClick, bool doubleClick, out string err)
        {
            err = null;
            if (GetForegroundWindow() != expectedHwnd)
            {
                err = String.Format("aborted click: pinned window {0} lost foreground right before move", FormatHwnd(expectedHwnd));
                return false;
            }

            int vx = GetSystemMetrics(SM_XVIRTUALSCREEN);
            int vy = GetSystemMetrics(SM_YVIRTUALSCREEN);
            int vw = GetSystemMetrics(SM_CXVIRTUALSCREEN);
            int vh = GetSystemMetrics(SM_CYVIRTUALSCREEN);
            if (vw <= 1 || vh <= 1)
            {
                err = "invalid virtual screen metrics";
                return false;
            }

            int normX = (int)Math.Round(((absX - vx) * 65535.0) / (vw - 1));
            int normY = (int)Math.Round(((absY - vy) * 65535.0) / (vh - 1));
            if (normX < 0) normX = 0;
            if (normX > 65535) normX = 65535;
            if (normY < 0) normY = 0;
            if (normY > 65535) normY = 65535;

            uint downFlag = rightClick ? MOUSEEVENTF_RIGHTDOWN : MOUSEEVENTF_LEFTDOWN;
            uint upFlag = rightClick ? MOUSEEVENTF_RIGHTUP : MOUSEEVENTF_LEFTUP;

            int cbSize = Marshal.SizeOf(typeof(INPUT));
            INPUT[] moveArr = new INPUT[1];
            moveArr[0].type = INPUT_MOUSE;
            moveArr[0].u.mi.dx = normX;
            moveArr[0].u.mi.dy = normY;
            moveArr[0].u.mi.dwFlags = MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK;

            INPUT[] downArr = new INPUT[1];
            downArr[0].type = INPUT_MOUSE;
            downArr[0].u.mi.dx = normX;
            downArr[0].u.mi.dy = normY;
            downArr[0].u.mi.dwFlags = downFlag | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK;

            INPUT[] upArr = new INPUT[1];
            upArr[0].type = INPUT_MOUSE;
            upArr[0].u.mi.dx = normX;
            upArr[0].u.mi.dy = normY;
            upArr[0].u.mi.dwFlags = upFlag | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK;

            // Step 1: Move cursor and wait ~1 frame (16ms) so game hover/hit-test registers.
            if (SendInput(1, moveArr, cbSize) != 1)
            {
                err = String.Format("SendInput mouse move failed (win32err={0})", Marshal.GetLastWin32Error());
                return false;
            }
            Thread.Sleep(MOUSE_HOVER_MS);

            // Step 2: Re-verify foreground right before pressing button, hold 35ms, then always release UP.
            int clicks = doubleClick ? 2 : 1;
            for (int c = 0; c < clicks; c++)
            {
                if (c > 0)
                {
                    Thread.Sleep(45);
                }
                if (GetForegroundWindow() != expectedHwnd)
                {
                    err = String.Format("aborted click ({0}/{1}): pinned window {2} lost foreground before press",
                        c + 1, clicks, FormatHwnd(expectedHwnd));
                    return false;
                }
                if (SendInput(1, downArr, cbSize) != 1)
                {
                    err = String.Format("SendInput mouse down failed (win32err={0})", Marshal.GetLastWin32Error());
                    return false;
                }
                Thread.Sleep(MOUSE_HOLD_MS);
                // Always send UP unconditionally so the mouse button never stays stuck down.
                if (SendInput(1, upArr, cbSize) != 1)
                {
                    err = String.Format("SendInput mouse up failed (win32err={0})", Marshal.GetLastWin32Error());
                    return false;
                }
            }
            return true;
        }

        private static int CmdClick(List<string> args)
        {
            if (args.Count != 1)
            {
                Console.Error.WriteLine("bkj-win: usage: bkj-win click <@uN>");
                return 1;
            }

            IntPtr hwnd;
            uint savedPid;
            string savedProc;
            string savedTitle;
            string err;
            if (!LoadPinnedTarget(out hwnd, out savedPid, out savedProc, out savedTitle, out err))
            {
                Console.Error.WriteLine("bkj-win: " + err);
                return 1;
            }

            RefEntry entry;
            if (!LoadRefEntry(hwnd, savedPid, args[0], out entry, out err))
            {
                Console.Error.WriteLine("bkj-win: " + err);
                return 1;
            }

            // Priority 1: Non-intrusive UIA pattern (no mouse move required).
            AutomationElement liveEl = FindElementByRuntimeId(hwnd, entry.RuntimeId);
            string patternUsed;
            if (TryInvokeUiaPattern(liveEl, out patternUsed))
            {
                Console.WriteLine(String.Format("Clicked {0} [{1}] \"{2}\" via {3}",
                    entry.RefId, entry.ControlType, entry.Name, patternUsed));
                return 0;
            }

            // Priority 2: Focus-guarded virtual-desktop mouse click fallback.
            string fgErr;
            if (!EnsureForeground(hwnd, out fgErr))
            {
                Console.Error.WriteLine("bkj-win: " + fgErr);
                return 1;
            }

            WindowInfo liveWin = InspectWindow(hwnd);
            if (liveWin == null || liveWin.Minimized || liveWin.W <= 0 || liveWin.H <= 0)
            {
                Console.Error.WriteLine("bkj-win: pinned window has invalid size");
                return 1;
            }

            int absX = liveWin.X + entry.RelX + (entry.W / 2);
            int absY = liveWin.Y + entry.RelY + (entry.H / 2);
            if (liveEl != null)
            {
                try
                {
                    System.Windows.Rect r = liveEl.Current.BoundingRectangle;
                    if (!r.IsEmpty && !double.IsInfinity(r.Left) && !double.IsInfinity(r.Top)
                        && r.Width >= 2.0 && r.Height >= 2.0)
                    {
                        absX = (int)Math.Round(r.Left + r.Width / 2.0);
                        absY = (int)Math.Round(r.Top + r.Height / 2.0);
                    }
                }
                catch
                {
                }
            }

            int relX = absX - liveWin.X;
            int relY = absY - liveWin.Y;
            if (relX < 0 || relX >= liveWin.W || relY < 0 || relY >= liveWin.H)
            {
                Console.Error.WriteLine(String.Format("bkj-win: {0} center (rel={1},{2}) is outside pinned window bounds ({3}x{4}); re-run bkj-win snap",
                    entry.RefId, relX, relY, liveWin.W, liveWin.H));
                return 1;
            }

            string clickErr;
            if (!SendVirtualDeskClick(hwnd, absX, absY, false, false, out clickErr))
            {
                Console.Error.WriteLine("bkj-win: " + clickErr);
                return 1;
            }

            Console.WriteLine(String.Format("Clicked {0} [{1}] \"{2}\" via mouse (rel={3},{4})",
                entry.RefId, entry.ControlType, entry.Name, relX, relY));
            return 0;
        }

        private static bool TryParseCoordToken(string raw, int dimSize, string axisName, out int resolvedPx, out string err)
        {
            resolvedPx = 0;
            err = null;
            string s = raw.Trim();
            if (s.IndexOf('.') >= 0)
            {
                double ratio;
                if (!double.TryParse(s, NumberStyles.Float, CultureInfo.InvariantCulture, out ratio)
                    || double.IsNaN(ratio) || double.IsInfinity(ratio))
                {
                    err = String.Format("invalid ratio coordinate '{0}' for {1}", raw, axisName);
                    return false;
                }
                if (ratio < 0.0 || ratio > 1.0)
                {
                    err = String.Format("click-xy ratio {0}={1} is outside 0.0..1.0; refused", axisName, raw);
                    return false;
                }
                resolvedPx = (int)Math.Round(ratio * Math.Max(0, dimSize - 1));
                return true;
            }

            int px;
            if (!int.TryParse(s, NumberStyles.Integer, CultureInfo.InvariantCulture, out px))
            {
                err = String.Format("{0} must be an integer pixel or 0.0..1.0 ratio (got '{1}')", axisName, raw);
                return false;
            }
            if (px < 0 || px >= dimSize)
            {
                err = String.Format("click-xy {0}={1} is outside pinned window bounds (0..{2}); refused",
                    axisName, px, dimSize - 1);
                return false;
            }
            resolvedPx = px;
            return true;
        }

        private static int CmdClickXy(List<string> args)
        {
            if (args.Count < 2)
            {
                Console.Error.WriteLine("bkj-win: usage: bkj-win click-xy <rel_x|0.0..1.0> <rel_y|0.0..1.0> [--double|--right] [--repeat N] [--delay-ms M]");
                return 1;
            }

            bool doubleClick = false;
            bool rightClick = false;
            int repeat = 1;
            int delayMs = DEFAULT_REPEAT_DELAY_MS;

            for (int i = 2; i < args.Count; i++)
            {
                if (args[i] == "--double")
                {
                    doubleClick = true;
                }
                else if (args[i] == "--right")
                {
                    rightClick = true;
                }
                else if (args[i] == "--repeat")
                {
                    if (i + 1 >= args.Count || !int.TryParse(args[++i], NumberStyles.Integer, CultureInfo.InvariantCulture, out repeat)
                        || repeat < 1 || repeat > MAX_REPEAT_COUNT)
                    {
                        Console.Error.WriteLine(String.Format("bkj-win: invalid --repeat (expected integer 1-{0})", MAX_REPEAT_COUNT));
                        return 1;
                    }
                }
                else if (args[i] == "--delay-ms")
                {
                    if (i + 1 >= args.Count || !int.TryParse(args[++i], NumberStyles.Integer, CultureInfo.InvariantCulture, out delayMs)
                        || delayMs < MIN_REPEAT_DELAY_MS || delayMs > MAX_REPEAT_DELAY_MS)
                    {
                        Console.Error.WriteLine(String.Format("bkj-win: invalid --delay-ms (expected integer {0}-{1})",
                            MIN_REPEAT_DELAY_MS, MAX_REPEAT_DELAY_MS));
                        return 1;
                    }
                }
                else
                {
                    Console.Error.WriteLine(String.Format("bkj-win: unknown click-xy option '{0}' (allowed: --double, --right, --repeat N, --delay-ms M)", args[i]));
                    return 1;
                }
            }

            if (doubleClick && rightClick)
            {
                Console.Error.WriteLine("bkj-win: --double and --right cannot be combined");
                return 1;
            }

            IntPtr hwnd;
            uint savedPid;
            string savedProc;
            string savedTitle;
            string err;
            if (!LoadPinnedTarget(out hwnd, out savedPid, out savedProc, out savedTitle, out err))
            {
                Console.Error.WriteLine("bkj-win: " + err);
                return 1;
            }

            WindowInfo live = InspectWindow(hwnd);
            if (live == null || live.Minimized || live.W <= 0 || live.H <= 0)
            {
                Console.Error.WriteLine("bkj-win: pinned window is minimized or invalid");
                return 1;
            }

            // Strict window-bounds guard BEFORE touching foreground or mouse.
            int relX;
            int relY;
            string coordErr;
            if (!TryParseCoordToken(args[0], live.W, "rel_x", out relX, out coordErr)
                || !TryParseCoordToken(args[1], live.H, "rel_y", out relY, out coordErr))
            {
                Console.Error.WriteLine("bkj-win: " + coordErr);
                return 1;
            }

            string fgErr;
            if (!EnsureForeground(hwnd, out fgErr))
            {
                Console.Error.WriteLine("bkj-win: " + fgErr);
                return 1;
            }

            int lastAbsX = 0;
            int lastAbsY = 0;
            for (int rep = 0; rep < repeat; rep++)
            {
                if (rep > 0)
                {
                    Thread.Sleep(delayMs);
                }
                if (GetForegroundWindow() != hwnd)
                {
                    Console.Error.WriteLine(String.Format(
                        "bkj-win: aborted click-xy at repeat {0}/{1}: pinned window {2} lost foreground",
                        rep + 1, repeat, FormatHwnd(hwnd)));
                    return 1;
                }

                live = InspectWindow(hwnd);
                if (live == null
                    || !TryParseCoordToken(args[0], live.W, "rel_x", out relX, out coordErr)
                    || !TryParseCoordToken(args[1], live.H, "rel_y", out relY, out coordErr))
                {
                    Console.Error.WriteLine("bkj-win: window bounds changed and target coordinate is now out of range");
                    return 1;
                }

                lastAbsX = live.X + relX;
                lastAbsY = live.Y + relY;
                string clickErr;
                if (!SendVirtualDeskClick(hwnd, lastAbsX, lastAbsY, rightClick, doubleClick, out clickErr))
                {
                    Console.Error.WriteLine("bkj-win: " + clickErr);
                    return 1;
                }
            }

            string suffix = doubleClick ? " [double]" : (rightClick ? " [right]" : "");
            if (repeat > 1)
            {
                Console.WriteLine(String.Format("Clicked rel=({0},{1}) abs=({2},{3}){4} (repeat={5}, delay={6}ms)",
                    relX, relY, lastAbsX, lastAbsY, suffix, repeat, delayMs));
            }
            else
            {
                Console.WriteLine(String.Format("Clicked rel=({0},{1}) abs=({2},{3}){4}",
                    relX, relY, lastAbsX, lastAbsY, suffix));
            }
            return 0;
        }

        private static bool SendUnicodeText(IntPtr expectedHwnd, string text, out string err)
        {
            err = null;
            if (GetForegroundWindow() != expectedHwnd)
            {
                err = String.Format("aborted text input: pinned window {0} is not foreground", FormatHwnd(expectedHwnd));
                return false;
            }

            if (IsFocusedElementPassword())
            {
                err = "refused text input: active focused control is a password field (use HITL)";
                return false;
            }

            List<INPUT> inputs = new List<INPUT>(text.Length * 2);
            for (int i = 0; i < text.Length; i++)
            {
                char ch = text[i];
                if (ch == '\r')
                {
                    continue;
                }
                if (ch == '\n')
                {
                    INPUT kd = new INPUT();
                    kd.type = INPUT_KEYBOARD;
                    kd.u.ki.wVk = VK_RETURN;
                    inputs.Add(kd);

                    INPUT ku = new INPUT();
                    ku.type = INPUT_KEYBOARD;
                    ku.u.ki.wVk = VK_RETURN;
                    ku.u.ki.dwFlags = KEYEVENTF_KEYUP;
                    inputs.Add(ku);
                    continue;
                }

                INPUT down = new INPUT();
                down.type = INPUT_KEYBOARD;
                down.u.ki.wVk = 0;
                down.u.ki.wScan = (ushort)ch;
                down.u.ki.dwFlags = KEYEVENTF_UNICODE;
                inputs.Add(down);

                INPUT up = new INPUT();
                up.type = INPUT_KEYBOARD;
                up.u.ki.wVk = 0;
                up.u.ki.wScan = (ushort)ch;
                up.u.ki.dwFlags = KEYEVENTF_UNICODE | KEYEVENTF_KEYUP;
                inputs.Add(up);
            }

            if (inputs.Count == 0)
            {
                return true;
            }

            int cbSize = Marshal.SizeOf(typeof(INPUT));
            // Send in moderate batches while keeping foreground check tight.
            const int BATCH = 64;
            for (int offset = 0; offset < inputs.Count; offset += BATCH)
            {
                if (GetForegroundWindow() != expectedHwnd)
                {
                    err = "aborted text input mid-stream: pinned window lost foreground";
                    return false;
                }
                int count = Math.Min(BATCH, inputs.Count - offset);
                INPUT[] slice = new INPUT[count];
                inputs.CopyTo(offset, slice, 0, count);
                uint sent = SendInput((uint)count, slice, cbSize);
                if (sent != (uint)count)
                {
                    err = String.Format("SendInput Unicode text failed (sent={0}/{1}, win32err={2})",
                        sent, count, Marshal.GetLastWin32Error());
                    return false;
                }
            }
            return true;
        }

        private static int CmdFill(List<string> args)
        {
            if (args.Count < 2)
            {
                Console.Error.WriteLine("bkj-win: usage: bkj-win fill <@uN> <text>");
                return 1;
            }

            string refId = args[0];
            List<string> textParts = new List<string>();
            for (int i = 1; i < args.Count; i++) textParts.Add(args[i]);
            string text = String.Join(" ", textParts.ToArray());

            IntPtr hwnd;
            uint savedPid;
            string savedProc;
            string savedTitle;
            string err;
            if (!LoadPinnedTarget(out hwnd, out savedPid, out savedProc, out savedTitle, out err))
            {
                Console.Error.WriteLine("bkj-win: " + err);
                return 1;
            }

            RefEntry entry;
            if (!LoadRefEntry(hwnd, savedPid, refId, out entry, out err))
            {
                Console.Error.WriteLine("bkj-win: " + err);
                return 1;
            }

            if (entry.IsPassword)
            {
                Console.Error.WriteLine(String.Format("bkj-win: refused fill on password control {0} (request user input via HITL)", entry.RefId));
                return 1;
            }

            AutomationElement liveEl = FindElementByRuntimeId(hwnd, entry.RuntimeId);
            if (liveEl != null)
            {
                bool livePwd = false;
                try { livePwd = liveEl.Current.IsPassword; } catch { }
                if (livePwd)
                {
                    Console.Error.WriteLine(String.Format("bkj-win: refused fill on live password control {0} (request user input via HITL)", entry.RefId));
                    return 1;
                }

                // Priority 1: Direct writable UIA ValuePattern (no focus/IME interference).
                try
                {
                    object pat;
                    if (liveEl.TryGetCurrentPattern(ValuePattern.Pattern, out pat))
                    {
                        ValuePattern vp = (ValuePattern)pat;
                        if (!vp.Current.IsReadOnly)
                        {
                            vp.SetValue(text);
                            Console.WriteLine(String.Format("Filled {0} [{1}] via ValuePattern ({2} chars)",
                                entry.RefId, entry.ControlType, text.Length));
                            return 0;
                        }
                    }
                }
                catch
                {
                    // Fall through to IME-safe Unicode SendInput when control rejects ValuePattern.SetValue.
                }
            }

            // Priority 2: Focus window + focus control + Ctrl+A + Unicode SendInput.
            string fgErr;
            if (!EnsureForeground(hwnd, out fgErr))
            {
                Console.Error.WriteLine("bkj-win: " + fgErr);
                return 1;
            }

            bool focusedControl = false;
            if (liveEl != null)
            {
                try
                {
                    liveEl.SetFocus();
                    Thread.Sleep(40);
                    focusedControl = true;
                }
                catch
                {
                }
            }

            if (!focusedControl)
            {
                WindowInfo liveWin = InspectWindow(hwnd);
                if (liveWin == null || liveWin.Minimized)
                {
                    Console.Error.WriteLine("bkj-win: pinned window invalid");
                    return 1;
                }
                int relX = entry.RelX + (entry.W / 2);
                int relY = entry.RelY + (entry.H / 2);
                if (relX < 0 || relX >= liveWin.W || relY < 0 || relY >= liveWin.H)
                {
                    Console.Error.WriteLine(String.Format("bkj-win: {0} is outside window bounds; re-run bkj-win snap", entry.RefId));
                    return 1;
                }
                string clickErr;
                if (!SendVirtualDeskClick(hwnd, liveWin.X + relX, liveWin.Y + relY, false, false, out clickErr))
                {
                    Console.Error.WriteLine("bkj-win: " + clickErr);
                    return 1;
                }
                Thread.Sleep(40);
            }

            KeySpec selectAll;
            string parseErr;
            if (TryParseKeyToken("Ctrl+A", out selectAll, out parseErr))
            {
                string keyErr;
                if (!SendKeySpec(hwnd, selectAll, out keyErr))
                {
                    Console.Error.WriteLine("bkj-win: " + keyErr);
                    return 1;
                }
                Thread.Sleep(30);
            }

            string typeErr;
            if (!SendUnicodeText(hwnd, text, out typeErr))
            {
                Console.Error.WriteLine("bkj-win: " + typeErr);
                return 1;
            }

            Console.WriteLine(String.Format("Filled {0} [{1}] via Unicode SendInput ({2} chars)",
                entry.RefId, entry.ControlType, text.Length));
            return 0;
        }

        private static int CmdType(List<string> args)
        {
            if (args.Count == 0)
            {
                Console.Error.WriteLine("bkj-win: usage: bkj-win type <text>");
                return 1;
            }

            string text = String.Join(" ", args.ToArray());

            IntPtr hwnd;
            uint savedPid;
            string savedProc;
            string savedTitle;
            string err;
            if (!LoadPinnedTarget(out hwnd, out savedPid, out savedProc, out savedTitle, out err))
            {
                Console.Error.WriteLine("bkj-win: " + err);
                return 1;
            }

            string fgErr;
            if (!EnsureForeground(hwnd, out fgErr))
            {
                Console.Error.WriteLine("bkj-win: " + fgErr);
                return 1;
            }

            string typeErr;
            if (!SendUnicodeText(hwnd, text, out typeErr))
            {
                Console.Error.WriteLine("bkj-win: " + typeErr);
                return 1;
            }

            Console.WriteLine(String.Format("Typed {0} chars via Unicode SendInput", text.Length));
            return 0;
        }

        private static bool TryMapSingleKey(string token, out ushort vk, out bool extended)
        {
            vk = 0;
            extended = false;
            string k = token.Trim().ToLowerInvariant();
            if (k == "enter" || k == "return") { vk = VK_RETURN; return true; }
            if (k == "escape" || k == "esc") { vk = VK_ESCAPE; return true; }
            if (k == "tab") { vk = VK_TAB; return true; }
            if (k == "backspace" || k == "bs") { vk = VK_BACK; return true; }
            if (k == "delete" || k == "del") { vk = VK_DELETE; extended = true; return true; }
            if (k == "insert" || k == "ins") { vk = VK_INSERT; extended = true; return true; }
            if (k == "space") { vk = VK_SPACE; return true; }
            if (k == "up") { vk = VK_UP; extended = true; return true; }
            if (k == "down") { vk = VK_DOWN; extended = true; return true; }
            if (k == "left") { vk = VK_LEFT; extended = true; return true; }
            if (k == "right") { vk = VK_RIGHT; extended = true; return true; }
            if (k == "home") { vk = VK_HOME; extended = true; return true; }
            if (k == "end") { vk = VK_END; extended = true; return true; }
            if (k == "pageup" || k == "pgup") { vk = VK_PRIOR; extended = true; return true; }
            if (k == "pagedown" || k == "pgdn") { vk = VK_NEXT; extended = true; return true; }

            if (k.Length == 1)
            {
                char ch = k[0];
                if (ch >= 'a' && ch <= 'z')
                {
                    vk = (ushort)('A' + (ch - 'a'));
                    return true;
                }
                if (ch >= '0' && ch <= '9')
                {
                    vk = (ushort)ch;
                    return true;
                }
            }

            if (k.StartsWith("f") && k.Length >= 2 && k.Length <= 3)
            {
                int fn;
                if (int.TryParse(k.Substring(1), NumberStyles.Integer, CultureInfo.InvariantCulture, out fn)
                    && fn >= 1 && fn <= 12)
                {
                    vk = (ushort)(0x70 + (fn - 1));
                    return true;
                }
            }
            return false;
        }

        private static bool TryParseKeyToken(string raw, out KeySpec spec, out string err)
        {
            spec = null;
            err = null;
            if (String.IsNullOrEmpty(raw))
            {
                err = "empty key token";
                return false;
            }

            string[] parts = raw.Split('+');
            List<ushort> mods = new List<ushort>();
            bool hasCtrl = false;
            bool hasAlt = false;

            for (int i = 0; i < parts.Length - 1; i++)
            {
                string m = parts[i].Trim().ToLowerInvariant();
                if (m == "win" || m == "lwin" || m == "rwin" || m == "meta" || m == "super" || m == "cmd")
                {
                    err = String.Format("OS-global system key '{0}' is forbidden", raw);
                    return false;
                }
                if (m == "ctrl" || m == "control")
                {
                    if (!mods.Contains(VK_CONTROL)) mods.Add(VK_CONTROL);
                    hasCtrl = true;
                }
                else if (m == "alt")
                {
                    if (!mods.Contains(VK_MENU)) mods.Add(VK_MENU);
                    hasAlt = true;
                }
                else if (m == "shift")
                {
                    if (!mods.Contains(VK_SHIFT)) mods.Add(VK_SHIFT);
                }
                else
                {
                    err = String.Format("unsupported key modifier '{0}' in '{1}'", parts[i], raw);
                    return false;
                }
            }

            string mainPart = parts[parts.Length - 1].Trim();
            string mainLow = mainPart.ToLowerInvariant();
            if (mainLow == "win" || mainLow == "lwin" || mainLow == "rwin" || mainLow == "meta" || mainLow == "super" || mainLow == "cmd")
            {
                err = String.Format("OS-global system key '{0}' is forbidden", raw);
                return false;
            }

            ushort vk;
            bool ext;
            if (!TryMapSingleKey(mainPart, out vk, out ext))
            {
                err = String.Format("unsupported key '{0}'", raw);
                return false;
            }

            // Block OS-level session/window switchers.
            if (hasAlt && (vk == VK_TAB || vk == VK_ESCAPE))
            {
                err = String.Format("OS-global window switcher '{0}' is forbidden", raw);
                return false;
            }
            if (hasCtrl && vk == VK_ESCAPE)
            {
                err = String.Format("OS-global system key '{0}' is forbidden", raw);
                return false;
            }
            if (hasCtrl && hasAlt && vk == VK_DELETE)
            {
                err = String.Format("OS-global system key '{0}' is forbidden", raw);
                return false;
            }

            spec = new KeySpec();
            spec.Modifiers = mods;
            spec.Vk = vk;
            spec.Extended = ext;
            return true;
        }

        private static INPUT MakeKeyInput(ushort vk, bool keyUp, bool extended)
        {
            INPUT inp = new INPUT();
            inp.type = INPUT_KEYBOARD;
            inp.u.ki.wVk = vk;
            inp.u.ki.wScan = (ushort)MapVirtualKey(vk, MAPVK_VK_TO_VSC);
            uint flags = 0;
            if (extended) flags |= KEYEVENTF_EXTENDEDKEY;
            if (keyUp) flags |= KEYEVENTF_KEYUP;
            inp.u.ki.dwFlags = flags;
            return inp;
        }

        private static bool SendKeySpec(IntPtr expectedHwnd, KeySpec spec, out string err)
        {
            err = null;
            if (GetForegroundWindow() != expectedHwnd)
            {
                err = String.Format("aborted keys: pinned window {0} is not foreground", FormatHwnd(expectedHwnd));
                return false;
            }

            // Populate hardware scancode (`wScan`) via MapVirtualKey and hold ~35ms between
            // key-down and key-up so both standard apps and Unity/DirectInput game loops catch it.
            List<INPUT> downSeq = new List<INPUT>();
            for (int i = 0; i < spec.Modifiers.Count; i++)
            {
                downSeq.Add(MakeKeyInput(spec.Modifiers[i], false, false));
            }
            downSeq.Add(MakeKeyInput(spec.Vk, false, spec.Extended));

            List<INPUT> upSeq = new List<INPUT>();
            upSeq.Add(MakeKeyInput(spec.Vk, true, spec.Extended));
            for (int i = spec.Modifiers.Count - 1; i >= 0; i--)
            {
                upSeq.Add(MakeKeyInput(spec.Modifiers[i], true, false));
            }

            int cbSize = Marshal.SizeOf(typeof(INPUT));
            INPUT[] downArr = downSeq.ToArray();
            uint sentDown = SendInput((uint)downArr.Length, downArr, cbSize);
            if (sentDown != (uint)downArr.Length)
            {
                // Best-effort release if partially sent.
                INPUT[] cleanupArr = upSeq.ToArray();
                SendInput((uint)cleanupArr.Length, cleanupArr, cbSize);
                err = String.Format("SendInput key-down failed (sent={0}/{1}, win32err={2})",
                    sentDown, downArr.Length, Marshal.GetLastWin32Error());
                return false;
            }

            Thread.Sleep(KEY_FRAME_HOLD_MS);

            // Always release keys even if foreground changed (e.g. Alt+F4 or modal dialog) so modifiers never stick.
            INPUT[] upArr = upSeq.ToArray();
            uint sentUp = SendInput((uint)upArr.Length, upArr, cbSize);
            if (sentUp != (uint)upArr.Length)
            {
                err = String.Format("SendInput key-up failed (sent={0}/{1}, win32err={2})",
                    sentUp, upArr.Length, Marshal.GetLastWin32Error());
                return false;
            }
            return true;
        }

        private static int CmdKeys(List<string> args)
        {
            if (args.Count == 0)
            {
                Console.Error.WriteLine("bkj-win: usage: bkj-win keys <key_or_combo...> [--repeat N] [--delay-ms M]");
                return 1;
            }

            int repeat = 1;
            int delayMs = DEFAULT_REPEAT_DELAY_MS;
            List<string> keyTokens = new List<string>();
            for (int i = 0; i < args.Count; i++)
            {
                if (args[i] == "--repeat")
                {
                    if (i + 1 >= args.Count || !int.TryParse(args[++i], NumberStyles.Integer, CultureInfo.InvariantCulture, out repeat)
                        || repeat < 1 || repeat > MAX_REPEAT_COUNT)
                    {
                        Console.Error.WriteLine(String.Format("bkj-win: invalid --repeat (expected integer 1-{0})", MAX_REPEAT_COUNT));
                        return 1;
                    }
                }
                else if (args[i] == "--delay-ms")
                {
                    if (i + 1 >= args.Count || !int.TryParse(args[++i], NumberStyles.Integer, CultureInfo.InvariantCulture, out delayMs)
                        || delayMs < MIN_REPEAT_DELAY_MS || delayMs > MAX_REPEAT_DELAY_MS)
                    {
                        Console.Error.WriteLine(String.Format("bkj-win: invalid --delay-ms (expected integer {0}-{1})",
                            MIN_REPEAT_DELAY_MS, MAX_REPEAT_DELAY_MS));
                        return 1;
                    }
                }
                else if (args[i].StartsWith("-"))
                {
                    Console.Error.WriteLine(String.Format("bkj-win: unknown keys option '{0}' (allowed: --repeat N, --delay-ms M)", args[i]));
                    return 1;
                }
                else
                {
                    keyTokens.Add(args[i]);
                }
            }

            if (keyTokens.Count == 0)
            {
                Console.Error.WriteLine("bkj-win: keys requires at least one key token");
                return 1;
            }

            // Validate every key token BEFORE focusing or sending anything.
            List<KeySpec> specs = new List<KeySpec>(keyTokens.Count);
            for (int i = 0; i < keyTokens.Count; i++)
            {
                KeySpec spec;
                string parseErr;
                if (!TryParseKeyToken(keyTokens[i], out spec, out parseErr))
                {
                    Console.Error.WriteLine("bkj-win: " + parseErr);
                    return 1;
                }
                specs.Add(spec);
            }

            IntPtr hwnd;
            uint savedPid;
            string savedProc;
            string savedTitle;
            string err;
            if (!LoadPinnedTarget(out hwnd, out savedPid, out savedProc, out savedTitle, out err))
            {
                Console.Error.WriteLine("bkj-win: " + err);
                return 1;
            }

            string fgErr;
            if (!EnsureForeground(hwnd, out fgErr))
            {
                Console.Error.WriteLine("bkj-win: " + fgErr);
                return 1;
            }

            for (int rep = 0; rep < repeat; rep++)
            {
                if (rep > 0)
                {
                    Thread.Sleep(delayMs);
                }
                if (GetForegroundWindow() != hwnd)
                {
                    Console.Error.WriteLine(String.Format(
                        "bkj-win: aborted keys at repeat {0}/{1}: pinned window {2} lost foreground",
                        rep + 1, repeat, FormatHwnd(hwnd)));
                    return 1;
                }

                for (int i = 0; i < specs.Count; i++)
                {
                    string sendErr;
                    if (!SendKeySpec(hwnd, specs[i], out sendErr))
                    {
                        Console.Error.WriteLine("bkj-win: " + sendErr);
                        return 1;
                    }
                    if (i + 1 < specs.Count)
                    {
                        Thread.Sleep(30);
                    }
                }
            }

            if (repeat > 1)
            {
                Console.WriteLine(String.Format("Sent keys: {0} (repeat={1}, delay={2}ms)",
                    String.Join(" ", keyTokens.ToArray()), repeat, delayMs));
            }
            else
            {
                Console.WriteLine("Sent keys: " + String.Join(" ", keyTokens.ToArray()));
            }
            return 0;
        }

        private static int CmdClose(List<string> args)
        {
            if (args.Count > 0)
            {
                Console.Error.WriteLine("bkj-win: usage: bkj-win close");
                return 1;
            }

            IntPtr hwnd;
            uint savedPid;
            string savedProc;
            string savedTitle;
            string err;
            if (!LoadPinnedTarget(out hwnd, out savedPid, out savedProc, out savedTitle, out err))
            {
                Console.Error.WriteLine("bkj-win: " + err);
                return 1;
            }

            if (!PostMessage(hwnd, WM_CLOSE, IntPtr.Zero, IntPtr.Zero))
            {
                Console.Error.WriteLine(String.Format("bkj-win: PostMessage(WM_CLOSE) failed (win32err={0})", Marshal.GetLastWin32Error()));
                return 1;
            }

            Console.WriteLine(String.Format("Posted WM_CLOSE to {0} (pid={1}, {2})", FormatHwnd(hwnd), savedPid, savedProc));
            return 0;
        }

        private static bool IsBitmapBlank(Bitmap bmp)
        {
            int w = bmp.Width;
            int h = bmp.Height;
            if (w <= 0 || h <= 0) return true;
            int stepX = Math.Max(1, w / 12);
            int stepY = Math.Max(1, h / 12);
            for (int y = stepY / 2; y < h; y += stepY)
            {
                for (int x = stepX / 2; x < w; x += stepX)
                {
                    Color c = bmp.GetPixel(x, y);
                    if (c.A != 0 && (c.R != 0 || c.G != 0 || c.B != 0))
                    {
                        return false;
                    }
                }
            }
            return true;
        }

        private static Bitmap ResizeBitmapFit(Bitmap src, int maxLongEdge, bool force24bpp)
        {
            int w = src.Width;
            int h = src.Height;
            int longest = Math.Max(w, h);
            int newW = w;
            int newH = h;
            if (longest > maxLongEdge)
            {
                double scale = (double)maxLongEdge / (double)longest;
                newW = Math.Max(1, (int)Math.Round(w * scale));
                newH = Math.Max(1, (int)Math.Round(h * scale));
            }
            else if (!force24bpp)
            {
                return null;
            }

            Bitmap dst = new Bitmap(newW, newH, PixelFormat.Format24bppRgb);
            using (Graphics g = Graphics.FromImage(dst))
            {
                g.CompositingQuality = System.Drawing.Drawing2D.CompositingQuality.HighQuality;
                g.InterpolationMode = System.Drawing.Drawing2D.InterpolationMode.HighQualityBicubic;
                g.SmoothingMode = System.Drawing.Drawing2D.SmoothingMode.HighQuality;
                g.PixelOffsetMode = System.Drawing.Drawing2D.PixelOffsetMode.HighQuality;
                g.DrawImage(src, 0, 0, newW, newH);
            }
            return dst;
        }

        private static byte[] EncodePngBytes(Bitmap bmp)
        {
            using (MemoryStream ms = new MemoryStream())
            {
                bmp.Save(ms, ImageFormat.Png);
                return ms.ToArray();
            }
        }

        private static void SaveBoundedPng(Bitmap src, string outPath, int requestedMaxEdge)
        {
            string parent = Path.GetDirectoryName(outPath);
            if (!String.IsNullOrEmpty(parent))
            {
                Directory.CreateDirectory(parent);
            }

            // Build descending edge ladder starting from requestedMaxEdge down to 640px (or requestedMaxEdge if smaller).
            // Aims for <= 800 KB soft target so full-color 3D/game PNGs stay lightweight without Python resize,
            // while never exceeding the 4 MB hard ceiling (below baekji's 5 MB `read` cap).
            int[] defaults = new int[] { 1600, 1280, 1024, 800, 640 };
            List<int> ladder = new List<int>();
            ladder.Add(requestedMaxEdge);
            for (int i = 0; i < defaults.Length; i++)
            {
                if (defaults[i] < requestedMaxEdge && !ladder.Contains(defaults[i]))
                {
                    ladder.Add(defaults[i]);
                }
            }

            byte[] bestBytes = null;
            for (int i = 0; i < ladder.Count; i++)
            {
                int edge = ladder[i];
                Bitmap candidate = ResizeBitmapFit(src, edge, true);
                byte[] bytes;
                if (candidate != null)
                {
                    using (candidate)
                    {
                        bytes = EncodePngBytes(candidate);
                    }
                }
                else
                {
                    bytes = EncodePngBytes(src);
                }

                bestBytes = bytes;
                if (bytes.Length <= SOFT_SHOT_BYTES)
                {
                    File.WriteAllBytes(outPath, bytes);
                    return;
                }
            }

            if (bestBytes != null && bestBytes.Length <= MAX_SHOT_BYTES)
            {
                File.WriteAllBytes(outPath, bestBytes);
                return;
            }

            // Extreme fallback if even 640px exceeded 4 MB.
            using (Bitmap tiny = ResizeBitmapFit(src, MIN_SHOT_LONG_EDGE, true))
            {
                File.WriteAllBytes(outPath, EncodePngBytes(tiny));
            }
        }

        private static int CmdShot(List<string> args)
        {
            string outPath = null;
            int maxEdge = DEFAULT_SHOT_LONG_EDGE;
            for (int i = 0; i < args.Count; i++)
            {
                if (args[i] == "--out" && i + 1 < args.Count)
                {
                    outPath = args[++i];
                }
                else if (args[i] == "--max-edge")
                {
                    if (i + 1 >= args.Count
                        || !int.TryParse(args[++i], NumberStyles.Integer, CultureInfo.InvariantCulture, out maxEdge)
                        || maxEdge < MIN_SHOT_LONG_EDGE || maxEdge > DEFAULT_SHOT_LONG_EDGE)
                    {
                        Console.Error.WriteLine(String.Format("bkj-win: invalid --max-edge (expected integer {0}-{1})",
                            MIN_SHOT_LONG_EDGE, DEFAULT_SHOT_LONG_EDGE));
                        return 1;
                    }
                }
                else
                {
                    Console.Error.WriteLine(String.Format("bkj-win: unknown shot option '{0}'", args[i]));
                    return 1;
                }
            }
            if (String.IsNullOrEmpty(outPath))
            {
                Console.Error.WriteLine("bkj-win: shot requires --out <path>");
                return 1;
            }

            IntPtr hwnd;
            uint savedPid;
            string savedProc;
            string savedTitle;
            string err;
            if (!LoadPinnedTarget(out hwnd, out savedPid, out savedProc, out savedTitle, out err))
            {
                Console.Error.WriteLine("bkj-win: " + err);
                return 1;
            }

            WindowInfo live = InspectWindow(hwnd);
            if (live == null || live.Minimized || live.W <= 0 || live.H <= 0)
            {
                Console.Error.WriteLine("bkj-win: pinned window is minimized or has zero size; restore it before shot");
                return 1;
            }

            using (Bitmap bmp = new Bitmap(live.W, live.H, PixelFormat.Format32bppArgb))
            {
                bool ok = false;
                using (Graphics g = Graphics.FromImage(bmp))
                {
                    IntPtr hdc = g.GetHdc();
                    try
                    {
                        ok = PrintWindow(hwnd, hdc, PW_RENDERFULLCONTENT);
                    }
                    finally
                    {
                        g.ReleaseHdc(hdc);
                    }
                }

                if (!ok || IsBitmapBlank(bmp))
                {
                    using (Graphics g2 = Graphics.FromImage(bmp))
                    {
                        g2.CopyFromScreen(live.X, live.Y, 0, 0, new System.Drawing.Size(live.W, live.H), CopyPixelOperation.SourceCopy);
                    }
                }

                SaveBoundedPng(bmp, outPath, maxEdge);
            }

            return 0;
        }
    }
}
