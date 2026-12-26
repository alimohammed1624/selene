// SPDX-License-Identifier: MIT
// Looks at programs for setup/programs.py: folders to choose one from, what a program
// draws with, and whether it really uses the GPU. install-apps.ps1 compiles this into
// selene-apps.exe, and PowerShell loads that as a library over SSH. So this runs as
// administrator, also when nobody is signed in. Every answer is JSON.
using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.Linq;
using System.Runtime.InteropServices;
using System.Security.Cryptography;
using System.Text;
using System.Text.RegularExpressions;
using System.Threading;
using System.Web.Script.Serialization;

public static class SelenePrograms
{
    // What selene-d3d.ps1 leaves beside a program.
    const string Record = "selene-d3d.json", Driver = "vulkan_virtio.dll";
    static readonly JavaScriptSerializer Json = new JavaScriptSerializer { MaxJsonLength = int.MaxValue };

    static string Answer(object value)
    {
        return Regex.Replace(Json.Serialize(value), @"[^\x00-\x7f]", c => "\\u" + ((int)c.Value[0]).ToString("x4"));
    }

    // --- Choosing a program ------------------------------------------------------

    // The folders and programs in a folder, or good places to start.
    public static string Browse(string folder)
    {
        if (folder == "") return Answer(new { folder, folders = Places().ToArray(), programs = new object[0] });
        var here = new DirectoryInfo(Environment.ExpandEnvironmentVariables(folder));
        if (!here.Exists) throw new DirectoryNotFoundException("There is no folder " + folder + ".");
        var clock = Stopwatch.StartNew();
        FileAttributes hidden = FileAttributes.Hidden | FileAttributes.System;
        return Answer(new
        {
            folder = here.FullName,
            folders = here.GetDirectories().Where(d => (d.Attributes & hidden) == 0).OrderBy(d => d.Name, StringComparer.CurrentCultureIgnoreCase)
                .Select(d => new { name = d.Name, path = d.FullName }).ToArray(),
            programs = here.GetFiles().Where(f => (f.Attributes & hidden) == 0 && Regex.IsMatch(f.Name, @"\.(exe|bat|cmd)$", RegexOptions.IgnoreCase))
                .OrderBy(f => f.Name, StringComparer.CurrentCultureIgnoreCase).Select(f => Entry(f.FullName, clock)).ToArray(),
        });
    }

    static IEnumerable<object> Places()
    {
        string home = Environment.GetFolderPath(Environment.SpecialFolder.UserProfile);
        var places = new[] {
            new[] { "Desktop", Path.Combine(home, "Desktop") }, new[] { "Downloads", Path.Combine(home, "Downloads") },
            new[] { "Program Files", Environment.GetEnvironmentVariable("ProgramFiles") }, new[] { "Program Files (x86)", Environment.GetEnvironmentVariable("ProgramFiles(x86)") },
            new[] { "Programs of this user", Path.Combine(home, @"AppData\Local\Programs") } };
        foreach (var place in places)
            if (place[1] != null && Directory.Exists(place[1])) yield return new { name = place[0], path = place[1] };
        foreach (DriveInfo drive in DriveInfo.GetDrives())
            if (drive.IsReady) yield return new { name = "Drive " + drive.Name.TrimEnd('\\') + (drive.VolumeLabel == "" ? "" : " (" + drive.VolumeLabel + ")"), path = drive.Name };
    }

    // What the programs say about themselves is on the disk, so stop looking after a second.
    static object Entry(string path, Stopwatch clock)
    {
        string about = "";
        try { if (clock.Elapsed.TotalSeconds < 1) about = (FileVersionInfo.GetVersionInfo(path).FileDescription ?? "").Trim(); }
        catch (IOException) { }
        return new { name = Path.GetFileName(path), path, about };
    }

    // The programs behind these windows, without those of Windows itself. selene-apps.cs asks
    // for this in the user's session, because nobody else sees its windows.
    public static object Shown(IEnumerable<IntPtr> windows)
    {
        var ids = new HashSet<int>(windows.Select(w => { int id; GetWindowThreadProcessId(w, out id); return id; }));
        var clock = Stopwatch.StartNew();
        return new
        {
            programs = Processes().Where(p => ids.Contains(p.Id) && Protected(p.Path) != "windows" && Protected(p.Path) != "store").Select(p => p.Path)
                .Distinct(StringComparer.OrdinalIgnoreCase).OrderBy(Path.GetFileName, StringComparer.CurrentCultureIgnoreCase).Select(p => Entry(p, clock)).ToArray()
        };
    }

    class Found { public int Id, Session; public string Path; }

    static List<Found> Processes()
    {
        var found = new List<Found>();
        foreach (Process process in Process.GetProcesses())
            using (process)
            {
                IntPtr handle = OpenProcess(0x1000 /* PROCESS_QUERY_LIMITED_INFORMATION */, false, process.Id);
                if (handle == IntPtr.Zero) continue;
                var name = new StringBuilder(1024);
                int length = name.Capacity;
                if (QueryFullProcessImageName(handle, 0, name, ref length)) found.Add(new Found { Id = process.Id, Session = process.SessionId, Path = name.ToString() });
                CloseHandle(handle);
            }
        return found;
    }

    static IEnumerable<Found> RunningIn(string folder)
    {
        return Processes().Where(p => folder.Equals(Path.GetDirectoryName(p.Path), StringComparison.OrdinalIgnoreCase));
    }

    // --- What a program draws with -------------------------------------------------

    // Everything that decides whether the DirectX layers can go beside this program.
    public static string Inspect(string path)
    {
        path = Environment.ExpandEnvironmentVariables(path);
        if (!File.Exists(path)) return Answer(new { path, missing = true });
        string folder = Path.GetDirectoryName(path), place = Protected(path);
        ushort machine = new Image(path).Machine;
        bool looks = place == "" && machine == 0x8664, complete = true;
        return Answer(new
        {
            path, folder, missing = false, place,
            bits = machine == 0x8664 ? "x64" : machine == 0x14c ? "x86" : machine == 0xaa64 ? "arm64" : "",
            draws = looks ? Draws(path, folder, out complete) : new string[0], complete,
            writable = looks && Writable(folder),
            running = RunningIn(folder).Select(p => Path.GetFileName(p.Path)).Distinct().ToArray(),
        });
    }

    // Why nothing may be added to this program's folder, or nothing.
    static string Protected(string path)
    {
        string folder = Path.GetDirectoryName(path) ?? path, home = Environment.GetFolderPath(Environment.SpecialFolder.UserProfile);
        if ((folder + "\\").StartsWith(Environment.GetEnvironmentVariable("SystemRoot") + "\\", StringComparison.OrdinalIgnoreCase)) return "windows";
        if (Regex.IsMatch(folder + "\\", @"\\(WindowsApps|SystemApps)\\", RegexOptions.IgnoreCase)) return "store";
        // Other programs lie here too, and would find the files.
        var shared = new[] { home, home + @"\Desktop", home + @"\Downloads", home + @"\Documents", Path.GetPathRoot(path),
            Environment.GetEnvironmentVariable("ProgramFiles"), Environment.GetEnvironmentVariable("ProgramFiles(x86)"), Environment.GetEnvironmentVariable("ProgramData") };
        return shared.Any(s => s != null && s.TrimEnd('\\').Equals(folder.TrimEnd('\\'), StringComparison.OrdinalIgnoreCase)) ? "shared" : "";
    }

    static bool Writable(string folder)
    {
        string trial = Path.Combine(folder, "selene-" + Guid.NewGuid().ToString("N") + ".tmp");
        try
        {
            using (new FileStream(trial, FileMode.CreateNew, FileAccess.Write, FileShare.None, 1, FileOptions.DeleteOnClose)) { }
            return true;
        }
        catch (UnauthorizedAccessException) { return false; }
        catch (IOException) { return false; }
    }

    static readonly Dictionary<string, string> Libraries = new Dictionary<string, string>(StringComparer.OrdinalIgnoreCase) {
        { "d3d12.dll", "DirectX 12" }, { "d3d11.dll", "DirectX 11" }, { "d3d10.dll", "DirectX 10" }, { "d3d10_1.dll", "DirectX 10" }, { "d3d9.dll", "DirectX 9" },
        { "d2d1.dll", "Direct2D" }, { "ddraw.dll", "DirectDraw" }, { "opengl32.dll", "OpenGL" }, { "vulkan-1.dll", "Vulkan" } };

    // The ways to draw that the program and the libraries beside it name. A large program on
    // a slow disk takes long, so `complete` is false if there was no time for all of it.
    static string[] Draws(string path, string folder, out bool complete)
    {
        var files = new List<string> { path };
        var folders = new Queue<string>(new[] { folder });
        var clock = Stopwatch.StartNew();
        while (folders.Count > 0 && files.Count < 2000)
        {
            string next = folders.Dequeue();
            try
            {
                // Its own files from an earlier time don't count.
                var ours = File.Exists(Path.Combine(next, Record)) ? Names(next) : new string[0];
                files.AddRange(Directory.GetFiles(next, "*.dll").Where(f => !ours.Contains(Path.GetFileName(f), StringComparer.OrdinalIgnoreCase)));
                foreach (string inner in Directory.GetDirectories(next)) folders.Enqueue(inner);
            }
            catch (UnauthorizedAccessException) { }
            catch (IOException) { }
        }
        var found = new HashSet<string>();
        complete = true;
        foreach (string file in files.Distinct(StringComparer.OrdinalIgnoreCase))
        {
            // Go on for a while after finding DirectX, because Direct2D matters too.
            bool enough = found.Contains("DirectX 11") || found.Contains("DirectX 12");
            if (!(complete = clock.Elapsed.TotalSeconds < (enough ? 10 : 25))) break;
            // A copy of DirectX or Vulkan itself says nothing about the program.
            if (file != path && Libraries.ContainsKey(Path.GetFileName(file))) continue;
            try { found.UnionWith(new Image(file).Names(Libraries.Keys).Select(n => Libraries[n])); }
            catch (UnauthorizedAccessException) { }
            catch (IOException) { }
        }
        return found.OrderBy(n => n).ToArray();
    }

    class Image
    {
        public readonly ushort Machine;
        readonly byte[] data;

        public Image(string path)
        {
            using (var file = new FileStream(path, FileMode.Open, FileAccess.Read, FileShare.ReadWrite | FileShare.Delete))
            {
                data = new byte[(int)Math.Min(file.Length, 256 << 20)];
                for (int at = 0, read; at < data.Length && (read = file.Read(data, at, data.Length - at)) > 0;) at += read;
            }
            if (data.Length < 64 || data[0] != 'M' || data[1] != 'Z') return;
            int header = BitConverter.ToInt32(data, 0x3c);
            if (header > 0 && header + 6 <= data.Length && BitConverter.ToUInt32(data, header) == 0x4550) Machine = BitConverter.ToUInt16(data, header + 4);
        }

        // Which of these file names occur in it, as ordinary or as wide text. The names of
        // linked libraries are ordinary text too, so this finds both kinds of use.
        public IEnumerable<string> Names(IEnumerable<string> wanted)
        {
            var found = new HashSet<string>();
            var names = wanted.ToArray();
            for (int i = 0; i < data.Length - 8; i++)
            {
                byte letter = (byte)(data[i] | 0x20);
                if (letter != 'd' && letter != 'o' && letter != 'v') continue;
                foreach (string name in names)
                    if (letter == name[0] && (At(i, name, 1) || At(i, name, 2)) && found.Add(name) && found.Count == names.Length) return found;
            }
            return found;
        }

        bool At(int start, string name, int width)
        {
            if (start + name.Length * width > data.Length) return false;
            // The name has to begin here: "myd3d11.dll" is another file.
            if (start >= width && char.IsLetterOrDigit((char)data[start - width]) && (width == 1 || data[start - 1] == 0)) return false;
            for (int i = 0; i < name.Length; i++)
            {
                byte letter = data[start + i * width];
                if ((letter >= 'A' && letter <= 'Z' ? letter | 0x20 : letter) != name[i] || width == 2 && data[start + i * 2 + 1] != 0) return false;
            }
            return true;
        }
    }

    // --- The files beside a program, and whether they work -----------------------------

    static Dictionary<string, string> Files(string folder)
    {
        var record = Json.Deserialize<Dictionary<string, object>>(File.ReadAllText(Path.Combine(folder, Record)));
        return ((System.Collections.IEnumerable)record["files"]).Cast<Dictionary<string, object>>().ToDictionary(f => (string)f["name"], f => (string)f["sha256"]);
    }

    static string[] Names(string folder)
    {
        try { return Files(folder).Keys.ToArray(); } catch (Exception) { return new string[0]; }
    }

    // none, in place, or replaced: an update of the program brought its own files.
    static string State(string folder)
    {
        if (folder == null || !File.Exists(Path.Combine(folder, Record))) return "none";
        try
        {
            foreach (var file in Files(folder))
                using (var hash = SHA256.Create())
                using (var stream = new FileStream(Path.Combine(folder, file.Key), FileMode.Open, FileAccess.Read, FileShare.ReadWrite | FileShare.Delete))
                    if (!file.Value.Equals(BitConverter.ToString(hash.ComputeHash(stream)).Replace("-", ""), StringComparison.OrdinalIgnoreCase)) return "replaced";
            return "in place";
        }
        catch (Exception) { return "replaced"; }        // a file or the record is gone or damaged
    }

    // The state of each of these programs' folders. `list` is a JSON list of paths.
    public static string States(string list)
    {
        var known = new Dictionary<string, string>(StringComparer.OrdinalIgnoreCase);
        return Answer(Json.Deserialize<string[]>(list).Select(path =>
        {
            string folder = "", state;
            try { folder = Directory.Exists(path) ? path : Path.GetDirectoryName(path); } catch (ArgumentException) { }
            if (!known.TryGetValue(folder, out state)) known[folder] = state = State(folder);
            return state;
        }).ToArray());
    }

    // What the programs in this folder have loaded: the added files, and Selene's driver.
    // Waits up to so many seconds for the driver, as long as one is open or about to be.
    // Windows counts no time for this driver, so the host looks what its GPU does.
    public static string Use(string folder, string seconds)
    {
        var clock = Stopwatch.StartNew();
        for (bool seen = false; ; Thread.Sleep(1000))
        {
            Usage now = Look(folder);
            seen |= now.running > 0;
            now.closed = now.running == 0 && (seen || Crashed(folder));
            if (now.closed || now.driver || now.files != "in place" || clock.Elapsed.TotalSeconds >= int.Parse(seconds)) return Answer(now);
        }
    }

    // Whether Windows wrote down in the last two minutes that a program of this folder failed.
    static bool Crashed(string folder)
    {
        try
        {
            string[] names = Directory.GetFiles(folder, "*.exe").Select(Path.GetFileName).ToArray();
            using (var log = new EventLog("Application"))
                for (int i = log.Entries.Count - 1, last = i - 40; i >= 0 && i > last; i--)
                {
                    EventLogEntry entry = log.Entries[i];
                    if (entry.TimeGenerated < DateTime.Now.AddMinutes(-2)) break;
                    if (entry.EntryType == EventLogEntryType.Error && names.Any(n => entry.Message.IndexOf(n, StringComparison.OrdinalIgnoreCase) >= 0)) return true;
                }
        }
        catch (Exception) { }       // no log, no answer
        return false;
    }

    // `age` is how many seconds the oldest of them runs, `others` how many other programs have the driver loaded.
    class Usage { public string files; public int running, others; public bool readable, driver, closed; public string[] layers; public double age; }

    static Usage Look(string folder)
    {
        var processes = RunningIn(folder).ToList();
        var layers = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
        var now = new Usage { files = State(folder), running = processes.Count };
        foreach (var process in processes)
            foreach (string module in Modules(process.Id, ref now.age))
            {
                now.readable = true;
                string name = Path.GetFileName(module);
                if (Driver.Equals(name, StringComparison.OrdinalIgnoreCase)) now.driver = true;
                if (Libraries.ContainsKey(name) && folder.Equals(Path.GetDirectoryName(module), StringComparison.OrdinalIgnoreCase)) layers.Add(name.ToLowerInvariant());
            }
        now.layers = layers.OrderBy(n => n).ToArray();
        if (now.driver) now.others = Drawing().Except(processes.Select(p => p.Id)).Count(id => { double age = 0; return Modules(id, ref age).Any(m => Driver.Equals(Path.GetFileName(m), StringComparison.OrdinalIgnoreCase)); });
        return now;
    }

    static string[] Modules(int id, ref double age)
    {
        try
        {
            using (var process = Process.GetProcessById(id))
            {
                age = Math.Max(age, (DateTime.Now - process.StartTime).TotalSeconds);
                return process.Modules.Cast<ProcessModule>().Select(m => m.FileName).ToArray();
            }
        }
        catch (Exception) { return new string[0]; }     // it ended just now, or protects itself
    }

    // Every process that Windows knows to use some GPU.
    static IEnumerable<int> Drawing()
    {
        return new PerformanceCounterCategory("GPU Engine").GetInstanceNames().Select(n => Regex.Match(n, @"^pid_(\d+)_")).Where(m => m.Success).Select(m => int.Parse(m.Groups[1].Value)).Distinct();
    }

    [DllImport("user32.dll")] static extern int GetWindowThreadProcessId(IntPtr window, out int process);
    [DllImport("kernel32.dll")] static extern IntPtr OpenProcess(int access, bool inherit, int id);
    [DllImport("kernel32.dll")] static extern bool CloseHandle(IntPtr handle);
    [DllImport("kernel32.dll", CharSet = CharSet.Unicode)] static extern bool QueryFullProcessImageName(IntPtr process, int flags, StringBuilder name, ref int length);
}
