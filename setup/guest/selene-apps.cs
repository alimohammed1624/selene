// SPDX-License-Identifier: MIT
// Runs without a window in the signed-in user's Windows session. setup/selene on
// the host reaches it through SSH and a named pipe, to list the programs with
// their icons and to open them in the session the user is looking at.
//
// install-apps.ps1 compiles this in the VM with the C# 5 compiler that is part
// of Windows, so nothing has to be built or downloaded for it.
using System;
using System.Collections.Generic;
using System.ComponentModel;
using System.Diagnostics;
using System.Drawing;
using System.Drawing.Imaging;
using System.IO;
using System.IO.Pipes;
using System.Linq;
using System.Runtime.InteropServices;
using System.Text;
using System.Text.RegularExpressions;
using System.Threading;
using System.Web.Script.Serialization;
using Microsoft.Win32;

static class SeleneApps
{
    const int IconSize = 128;

    static void Main(string[] arguments)
    {
        // Moving the mouse is a process of its own with administrator rights: Windows ignores movement
        // from a program without them while one that has them is in front. The programs opened here
        // must not get these rights.
        bool mouse = arguments.Length == 1 && arguments[0] == "mouse";
        // One per session is enough. Remote Desktop starts it again on every connection.
        bool first;
        using (new Mutex(true, mouse ? @"Local\selene-mouse" : @"Local\selene-apps", out first))
        {
            if (!first) return;
            SetProcessDpiAwarenessContext((IntPtr)(-4));
            // Windows keeps single windows and the desktop in separate sessions. rdpinit
            // stands in for the desktop in the first kind. This may run before either.
            bool single = false;
            for (int i = 0; i < 600 && !(single = Runs("rdpinit")) && !Runs("explorer"); i++) Thread.Sleep(100);
            if (mouse)
            {
                if (!single) SeleneMouse.Serve();
                return;
            }
            if (single)
            {
                // Nothing lasting: this changes only the running session.
                var still = new AnimationInfo { Size = 8 };
                SystemParametersInfo(0x49 /* SPI_SETANIMATION */, 8, ref still, 0);
                var thread = new Thread(SettleStoreWindows);
                thread.SetApartmentState(ApartmentState.STA);
                thread.IsBackground = true;
                thread.Start();
            }
            string name = "selene-apps-" + (single ? "windows" : "desktop");
            while (true)
            {
                var pipe = new NamedPipeServerStream(name, PipeDirection.InOut, 16);
                pipe.WaitForConnection();
                var thread = new Thread(Answer);
                thread.SetApartmentState(ApartmentState.STA);   // the Windows shell needs it
                thread.IsBackground = true;
                thread.Start(pipe);
            }
        }
    }

    static bool Runs(string name)
    {
        int session = Process.GetCurrentProcess().SessionId;
        return Process.GetProcessesByName(name).Any(p => p.SessionId == session);
    }

    // A request is one line: JSON in Base64. The answer is JSON in plain ASCII.
    static void Answer(object connection)
    {
        using (var pipe = (NamedPipeServerStream)connection)
        {
            try
            {
                var json = new JavaScriptSerializer { MaxJsonLength = int.MaxValue };
                object answer;
                try
                {
                    string line = new StreamReader(pipe).ReadLine() ?? "";
                    var request = json.Deserialize<Dictionary<string, object>>(Encoding.UTF8.GetString(Convert.FromBase64String(line)));
                    answer = Handle(request);
                }
                catch (Exception error) { answer = new { error = error.Message }; }
                string text = Regex.Replace(json.Serialize(answer), @"[^\x00-\x7f]", c => "\\u" + ((int)c.Value[0]).ToString("x4"));
                byte[] bytes = Encoding.ASCII.GetBytes(text + "\n");
                pipe.Write(bytes, 0, bytes.Length);
                pipe.WaitForPipeDrain();
            }
            catch (IOException) { }     // the other side went away
        }
    }

    static List<IntPtr> Refused = new List<IntPtr>();

    static object Handle(Dictionary<string, object> request)
    {
        // Wait until the session is shown by the window that the user will look at.
        string client = Text(request, "client");
        for (int i = 0; client != "" && !client.Equals(ClientName(), StringComparison.OrdinalIgnoreCase); i++)
        {
            if (i == 900) throw new TimeoutException("The session did not connect.");
            Thread.Sleep(100);
        }
        switch (Text(request, "do"))
        {
            case "hello": return new { client = ClientName(), windows = Windows().Select(Title).ToArray() };
            case "list": return new { apps = StartMenu().Concat(SteamGames()).ToArray() };
            case "prepared": return new { folders = Prepared(Text(request, "path")) };
            case "shown": return SelenePrograms.Shown(Windows());
            case "describe": return Describe(Text(request, "path"));
            case "open": return Open(Text(request, "target"), Text(request, "arguments"), Convert.ToInt32(request["wait"]));
            case "close":
                // Asks each window once, and lists those that are left. Windows doesn't let this
                // program close one with administrator rights; that is left to the shutdown.
                if (Text(request, "again") != "True") Refused = Windows().Where(w => !PostMessage(w, 0x0010 /* WM_CLOSE */, IntPtr.Zero, IntPtr.Zero)).ToList();
                return new { windows = Windows().Except(Refused).Select(Title).ToArray() };
            default: throw new ArgumentException("unknown request");
        }
    }

    static string Text(Dictionary<string, object> from, string name)
    {
        object value;
        return from.TryGetValue(name, out value) && value != null ? value.ToString() : "";
    }

    // --- What can be opened ------------------------------------------------

    // The Start menu's own list: desktop programs and Store apps, without documents, web
    // pages and Steam's shortcuts to games, which SteamGames lists.
    static IEnumerable<object> StartMenu()
    {
        dynamic shell = Activator.CreateInstance(Type.GetTypeFromProgID("Shell.Application"));
        foreach (dynamic item in shell.NameSpace("shell:AppsFolder").Items())
        {
            string name = item.Name, id = item.Path;
            if (id == "Microsoft.Windows.Shell.RunDialog") continue;       // belongs to the taskbar and does nothing without it
            string target = (item.ExtendedProperty("System.Link.TargetParsingPath") as string) ?? "";
            if (Regex.IsMatch(target, @"\.(txt|rtf|pdf|chm|html?|url|ini|xml)$|^(https?|steam):", RegexOptions.IgnoreCase) || id.StartsWith("http")) continue;
            if (Regex.IsMatch(name, @"^uninstall\b|\buninstall(er)?$", RegexOptions.IgnoreCase) || Regex.IsMatch(target, @"\\unins\d*\.exe$", RegexOptions.IgnoreCase)) continue;
            yield return new { id = "app:" + id, name, kind = id.Contains("!") ? "store" : "program", target, icon = Icon(@"shell:AppsFolder\" + id) };
        }
    }

    static IEnumerable<object> SteamGames()
    {
        var steam = Registry.GetValue(@"HKEY_LOCAL_MACHINE\SOFTWARE\WOW6432Node\Valve\Steam", "InstallPath", null) as string;
        if (steam == null) yield break;
        var libraries = new List<string> { steam };
        string list = Path.Combine(steam, @"steamapps\libraryfolders.vdf");
        if (File.Exists(list))
            libraries.AddRange(Regex.Matches(File.ReadAllText(list), "\"path\"\\s+\"([^\"]+)\"").Cast<Match>().Select(m => m.Groups[1].Value.Replace(@"\\", @"\")));
        foreach (string library in libraries.Select(p => p.TrimEnd('\\')).Distinct(StringComparer.OrdinalIgnoreCase))
        {
            string apps = Path.Combine(library, "steamapps");
            if (!Directory.Exists(apps)) continue;
            foreach (string file in Directory.GetFiles(apps, "appmanifest_*.acf"))
            {
                string about = File.ReadAllText(file), id = Value(about, "appid"), name = Value(about, "name");
                string folder = Path.Combine(apps, "common", Value(about, "installdir"));
                int state;
                int.TryParse(Value(about, "StateFlags"), out state);
                // 4 means fully installed. 228980 holds parts that games share.
                if ((state & 4) == 0 || id == "" || id == "228980" || Value(about, "installdir") == "" || !Directory.Exists(folder)) continue;
                string[] programs = Programs(folder);
                bool prepared = Prepared(folder).Length > 0;
                string look = programs.FirstOrDefault(p => !Regex.IsMatch(Path.GetFileName(p), "crash|unins|setup|redist|report|launcher", RegexOptions.IgnoreCase));
                yield return new { id = "steam:" + id, name, kind = "game", target = folder, prepared, icon = look == null ? "" : Icon(look) };
            }
        }
    }

    static string Value(string text, string name)
    {
        return Regex.Match(text, "\"" + name + "\"\\s+\"([^\"]*)\"", RegexOptions.IgnoreCase).Groups[1].Value.Replace(@"\\", @"\");
    }

    // Program files of a game, those nearest to its top folder first.
    static string[] Programs(string folder)
    {
        var found = new List<string>();
        var folders = new Queue<string>(new[] { folder });
        while (folders.Count > 0)
        {
            string next = folders.Dequeue();
            try
            {
                found.AddRange(Directory.GetFiles(next, "*.exe"));
                foreach (string inner in Directory.GetDirectories(next)) folders.Enqueue(inner);
            }
            catch (UnauthorizedAccessException) { }
            catch (IOException) { }
        }
        return found.ToArray();
    }

    // Folders of a game that hold the DirectX layers. selene-d3d.ps1 leaves its record
    // there. A single program only counts for its own folder: other games may lie below it.
    static string[] Prepared(string path)
    {
        return (File.Exists(path) ? new[] { path } : Programs(path)).Select(Path.GetDirectoryName).Distinct().Where(d => File.Exists(Path.Combine(d, "selene-d3d.json"))).ToArray();
    }

    static object Describe(string path)
    {
        path = Environment.ExpandEnvironmentVariables(path.Trim().Trim('"'));
        if (Directory.Exists(path)) throw new FileNotFoundException(path + " is a folder. Name the program in it.");
        if (!File.Exists(path)) throw new FileNotFoundException("There is no file " + path + ".");
        if (!Regex.IsMatch(path, @"\.(exe|com|bat|cmd|msc|lnk)$", RegexOptions.IgnoreCase)) throw new ArgumentException(Path.GetFileName(path) + " is not a program.");
        path = Path.GetFullPath(path);
        string name = FileVersionInfo.GetVersionInfo(path).FileDescription;
        return new { path, name = string.IsNullOrWhiteSpace(name) ? Path.GetFileNameWithoutExtension(path) : name.Trim(), icon = Icon(path) };
    }

    // The icon as PNG in Base64, or nothing.
    static string Icon(string name)
    {
        IntPtr handle = IntPtr.Zero;
        try
        {
            IShellItemImageFactory factory;
            Guid type = typeof(IShellItemImageFactory).GUID;
            if (SHCreateItemFromParsingName(name, IntPtr.Zero, ref type, out factory) != 0) return "";
            if (factory.GetImage(new NativeSize { Width = IconSize, Height = IconSize }, 4 /* the icon only */, out handle) != 0) return "";
            // Bitmap.FromHbitmap would lose the transparency, so read the pixels directly.
            var section = new DibSection();
            if (GetObject(handle, Marshal.SizeOf(section), ref section) == 0 || section.BitsPixel != 32 || section.Bits == IntPtr.Zero) return "";
            using (var view = new Bitmap(section.Width, section.Height, section.WidthBytes, PixelFormat.Format32bppPArgb, section.Bits))
            using (var image = new Bitmap(view))
            using (var file = new MemoryStream())
            {
                if (section.InfoHeight > 0) image.RotateFlip(RotateFlipType.RotateNoneFlipY);     // rows start at the bottom
                image.Save(file, ImageFormat.Png);
                return Convert.ToBase64String(file.ToArray());
            }
        }
        catch (Exception) { return ""; }    // a program without a picture is still useful
        finally { if (handle != IntPtr.Zero) DeleteObject(handle); }
    }

    // --- Opening and windows -------------------------------------------------

    // Opens a program the way the Start menu does and waits until its window shows.
    static object Open(string target, string arguments, int seconds)
    {
        var before = new HashSet<IntPtr>(Windows());
        IntPtr front = GetForegroundWindow();
        var start = new ProcessStartInfo(target, arguments) { UseShellExecute = true };
        if (Path.IsPathRooted(target)) start.WorkingDirectory = Path.GetDirectoryName(target);
        var clock = Stopwatch.StartNew();
        while (true)
        {
            try { using (Process.Start(start)) { } break; }
            catch (Win32Exception error)
            {
                if (error.NativeErrorCode == 1223) return new { cancelled = true };     // the user said no to Windows' question
                // A Store app that was closed just now is still ending (ERROR_INVALID_STATE).
                if (error.NativeErrorCode != 5023 || clock.Elapsed.TotalSeconds > 15) throw;
                Thread.Sleep(300);
            }
        }
        for (; clock.Elapsed.TotalSeconds < seconds; Thread.Sleep(100))
        {
            IntPtr window = Windows().FirstOrDefault(w => !before.Contains(w));
            // Some programs show the window they already had.
            if (window == IntPtr.Zero && GetForegroundWindow() != front && before.Contains(GetForegroundWindow())) window = GetForegroundWindow();
            if (window == IntPtr.Zero) continue;
            SwitchToThisWindow(window, true);
            return new { window = Title(window) };
        }
        return new { window = (string)null };
    }

    // The windows that would have a button in the taskbar.
    static List<IntPtr> Windows()
    {
        var found = new List<IntPtr>();
        EnumWindows((window, _) =>
        {
            int style = GetWindowLong(window, -20), hidden;     // GWL_EXSTYLE
            if (!IsWindowVisible(window) || GetWindowTextLength(window) == 0) return true;
            if ((style & 0x80) != 0 || ((style & 0x40000) == 0 && GetWindow(window, 4) != IntPtr.Zero)) return true;     // a tool, or part of another window
            if (DwmGetWindowAttribute(window, 14, out hidden, 4) == 0 && hidden != 0) return true;                       // a sleeping Store app
            if (ClassName(window) == "Progman" || Title(window) == "RemoteApp Marker Window") return true;                 // the desktop, and part of Remote Desktop
            found.Add(window);
            return true;
        }, IntPtr.Zero);
        return found;
    }

    static string ClassName(IntPtr window)
    {
        var name = new StringBuilder(64);
        GetClassName(window, name, name.Capacity);
        return name.ToString();
    }

    // Remote Desktop needs help with Store apps. The app's own window lies inside a
    // frame, and Windows leaves it behind when the frame moves (seen with KB5135000):
    // then only the frame's colour shows. The frame also grows while the app loads, and
    // the last step can get lost, which cuts it off. And it has no icon of its own. So
    // keep the app in its frame, and once it has loaded, give the frame another pixel
    // and an icon.
    static void SettleStoreWindows()
    {
        var done = new HashSet<IntPtr>();
        var last = new Dictionary<IntPtr, Rect>();
        var moved = new Dictionary<IntPtr, DateTime>();
        string client = "";
        for (; ; Thread.Sleep(150))
        {
            try
            {
                List<IntPtr> windows = Windows().Where(w => ClassName(w) == "ApplicationFrameWindow").ToList();
                if (client != (client = ClientName())) { done.Clear(); last.Clear(); }      // shown anew
                done.IntersectWith(windows);
                foreach (IntPtr window in windows)
                {
                    Rect now, before;
                    // The app's window moves into the frame when the start picture goes.
                    IntPtr app = FindWindowEx(window, IntPtr.Zero, "Windows.UI.Core.CoreWindow", null);
                    if (app == IntPtr.Zero || IsIconic(window) || !GetWindowRect(window, out now)) continue;
                    KeepInFrame(window, app);
                    if (!last.TryGetValue(window, out before) || !before.Equals(now)) moved[window] = DateTime.UtcNow;
                    last[window] = now;
                    if (DateTime.UtcNow - moved[window] < TimeSpan.FromSeconds(0.7) || !done.Add(window)) continue;
                    if (!IsZoomed(window)) SetWindowPos(window, IntPtr.Zero, 0, 0, now.Right - now.Left + 1, now.Bottom - now.Top + 1, 0x16);   // size only
                    SetIcon(window);
                }
            }
            catch (Exception) { }       // the window closed meanwhile
        }
    }

    static void KeepInFrame(IntPtr window, IntPtr app)
    {
        // This part of the frame is always in place: the app without its title bar.
        Rect inside, title, now;
        IntPtr sink = FindWindowEx(window, IntPtr.Zero, "ApplicationFrameInputSinkWindow", null), bar = IntPtr.Zero;
        do bar = FindWindowEx(window, bar, "ApplicationFrameTitleBarWindow", null); while (bar != IntPtr.Zero && !IsWindowVisible(bar));
        if (!GetWindowRect(sink, out inside) || !GetWindowRect(bar, out title) || !GetWindowRect(app, out now)) return;
        // An app can draw its own title bar. It is taller then.
        int top = now.Bottom - now.Top > inside.Bottom - inside.Top ? title.Top : inside.Top;
        if (now.Left == inside.Left && now.Top == top) return;
        var place = new NativePoint { X = inside.Left, Y = top };
        ScreenToClient(window, ref place);
        SetWindowPos(app, IntPtr.Zero, place.X, place.Y, 0, 0, 0x4015);        // position only, without waiting for the app
    }

    static void SetIcon(IntPtr window)
    {
        IPropertyStore store; PropVariant id;
        Guid type = typeof(IPropertyStore).GUID;
        var key = new PropertyKey { Format = new Guid("9F4C2855-9F79-4B39-A8D0-E1D42DE1D5F3"), Id = 5 };      // PKEY_AppUserModel_ID
        if (SHGetPropertyStoreForWindow(window, ref type, out store) != 0) return;
        store.GetValue(ref key, out id);
        if (id.Kind != 31 /* VT_LPWSTR */) return;
        using (var file = new MemoryStream(Convert.FromBase64String(Icon(@"shell:AppsFolder\" + Marshal.PtrToStringUni(id.Text)))))
        using (var image = new Bitmap(file))
        using (var small = new Bitmap(image, 32, 32))
        {
            // Windows needs both icons as long as the window exists, so they are not freed.
            SendMessage(window, 0x80 /* WM_SETICON */, (IntPtr)1, image.GetHicon());
            SendMessage(window, 0x80, IntPtr.Zero, small.GetHicon());
        }
    }

    static string Title(IntPtr window)
    {
        var text = new StringBuilder(256);
        GetWindowText(window, text, text.Capacity);
        return text.ToString();
    }

    // The name of the computer that shows this session, or nothing.
    static string ClientName()
    {
        IntPtr text; int length;
        if (!WTSQuerySessionInformation(IntPtr.Zero, -1, 8 /* WTSConnectState */, out text, out length)) return "";
        int state = Marshal.ReadInt32(text);
        WTSFreeMemory(text);
        if (state != 0 || !WTSQuerySessionInformation(IntPtr.Zero, -1, 10 /* WTSClientName */, out text, out length)) return "";
        string name = Marshal.PtrToStringUni(text);
        WTSFreeMemory(text);
        return name;
    }

    // --- Windows functions -----------------------------------------------------

    [StructLayout(LayoutKind.Sequential)]
    struct NativeSize { public int Width, Height; }

    [StructLayout(LayoutKind.Sequential)]
    struct DibSection
    {
        public int Type, Width, Height, WidthBytes; public short Planes, BitsPixel; public IntPtr Bits;             // BITMAP
        public int InfoSize, InfoWidth, InfoHeight; public short InfoPlanes, InfoBits;                              // BITMAPINFOHEADER
        public int Compression, SizeImage, XPels, YPels, Used, Important;
        public int Red, Green, Blue; public IntPtr Section; public int Offset;
    }

    [ComImport, Guid("bcc18b79-ba16-442f-80c4-8a59c30c463b"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
    interface IShellItemImageFactory { [PreserveSig] int GetImage(NativeSize size, int flags, out IntPtr bitmap); }

    [StructLayout(LayoutKind.Sequential)] struct NativePoint { public int X, Y; }
    [StructLayout(LayoutKind.Sequential)] struct Rect { public int Left, Top, Right, Bottom; }
    [StructLayout(LayoutKind.Sequential)] struct AnimationInfo { public int Size, Animate; }
    [StructLayout(LayoutKind.Sequential, Pack = 4)] struct PropertyKey { public Guid Format; public int Id; }
    [StructLayout(LayoutKind.Sequential)] struct PropVariant { public short Kind, A, B, C; public IntPtr Text, Rest; }

    [ComImport, Guid("886D8EEB-8CF2-4446-8D02-CDBA1DBDCF99"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
    interface IPropertyStore
    {
        void GetCount(out int count);
        void GetAt(int index, out PropertyKey key);
        void GetValue(ref PropertyKey key, out PropVariant value);
    }

    delegate bool EnumWindow(IntPtr window, IntPtr parameter);

    [DllImport("shell32.dll", CharSet = CharSet.Unicode)]
    static extern int SHCreateItemFromParsingName(string name, IntPtr context, ref Guid type, out IShellItemImageFactory item);
    [DllImport("gdi32.dll")] static extern int GetObject(IntPtr handle, int size, ref DibSection section);
    [DllImport("gdi32.dll")] static extern bool DeleteObject(IntPtr handle);
    [DllImport("shell32.dll")] static extern int SHGetPropertyStoreForWindow(IntPtr window, ref Guid type, out IPropertyStore store);
    [DllImport("user32.dll")] static extern bool SystemParametersInfo(int action, int parameter, ref AnimationInfo value, int flags);
    [DllImport("user32.dll")] static extern IntPtr SendMessage(IntPtr window, int message, IntPtr first, IntPtr second);
    [DllImport("user32.dll")] static extern bool GetWindowRect(IntPtr window, out Rect rect);
    [DllImport("user32.dll")] static extern bool SetWindowPos(IntPtr window, IntPtr after, int x, int y, int width, int height, int flags);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)]
    static extern IntPtr FindWindowEx(IntPtr parent, IntPtr after, string name, string title);
    [DllImport("user32.dll")] static extern bool IsIconic(IntPtr window);
    [DllImport("user32.dll")] static extern bool ScreenToClient(IntPtr window, ref NativePoint point);
    [DllImport("user32.dll")] static extern bool IsZoomed(IntPtr window);
    [DllImport("user32.dll")] static extern bool SetProcessDpiAwarenessContext(IntPtr value);
    [DllImport("user32.dll")] static extern bool EnumWindows(EnumWindow callback, IntPtr parameter);
    [DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr window);
    [DllImport("user32.dll")] static extern int GetWindowLong(IntPtr window, int index);
    [DllImport("user32.dll")] static extern IntPtr GetWindow(IntPtr window, int relation);
    [DllImport("user32.dll")] static extern IntPtr GetForegroundWindow();
    [DllImport("user32.dll")] static extern void SwitchToThisWindow(IntPtr window, bool alt);
    [DllImport("user32.dll")] static extern bool PostMessage(IntPtr window, int message, IntPtr first, IntPtr second);
    [DllImport("user32.dll")] static extern int GetWindowTextLength(IntPtr window);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern int GetWindowText(IntPtr window, StringBuilder text, int length);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern int GetClassName(IntPtr window, StringBuilder text, int length);
    [DllImport("dwmapi.dll")] static extern int DwmGetWindowAttribute(IntPtr window, int attribute, out int value, int size);
    [DllImport("wtsapi32.dll", EntryPoint = "WTSQuerySessionInformationW")]
    static extern bool WTSQuerySessionInformation(IntPtr server, int session, int kind, out IntPtr buffer, out int length);
    [DllImport("wtsapi32.dll")] static extern void WTSFreeMemory(IntPtr buffer);
}
