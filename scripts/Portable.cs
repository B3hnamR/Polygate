using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Drawing;
using System.IO;
using System.IO.Compression;
using System.Reflection;
using System.Security.Cryptography;
using System.Threading;
using System.Windows.Forms;

[assembly: AssemblyProduct("Polygate")]
[assembly: AssemblyTitle("Polygate")]

sealed class Portable : Form {
    readonly Label status = new Label { Text = "Preparing Polygate…", AutoSize = true, Left = 25, Top = 78 };
    readonly ProgressBar bar = new ProgressBar { Left = 28, Top = 115, Width = 374, Height = 10 };
    readonly string root = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData), "Polygate", "portable");
    readonly string exe = Application.ExecutablePath;
    readonly List<Entry> files = new List<Entry>();
    string folder, log;
    long total;
    int previous = -1;
    class Entry { public string name, digest; public long length; }

    readonly bool minimized = Array.IndexOf(Environment.GetCommandLineArgs(), "--login-minimized") >= 0;
    Portable() {
        if (minimized) { ShowInTaskbar = false; Opacity = 0; }
        Text = "Polygate";
        Icon = Icon.ExtractAssociatedIcon(exe);
        FormBorderStyle = FormBorderStyle.FixedDialog;
        StartPosition = FormStartPosition.CenterScreen;
        MaximizeBox = ControlBox = false;
        Font = new Font("Segoe UI", 10);
        BackColor = Color.White;
        ClientSize = new Size(430, 158);
        Controls.Add(new Label { Text = "Polygate", Font = new Font("Segoe UI", 21, FontStyle.Bold), AutoSize = true, Left = 20, Top = 19 });
        Controls.Add(status);
        Controls.Add(bar);
        Shown += delegate { new Thread(Run).Start(); };
    }

    [STAThread] static void Main(string[] args) {
        Application.EnableVisualStyles();
        using (var gate = new Mutex(false, @"Local\Polygate.Portable.Start")) {
            try { if (!gate.WaitOne(0)) return; } catch (AbandonedMutexException) {}
            try { Application.Run(new Portable()); } finally { gate.ReleaseMutex(); }
        }
    }

    static string Hex(byte[] b) { return BitConverter.ToString(b).Replace("-", "").ToLowerInvariant(); }
    void Report(string message, int percent) {
        if (percent == previous) return;
        previous = percent;
        Invoke(new Action(delegate { status.Text = message; bar.Value = percent; }));
    }
    void Log(string message) {
        try { File.AppendAllText(log, DateTime.UtcNow.ToString("o") + " " + message + Environment.NewLine); }
        catch (IOException) {} catch (UnauthorizedAccessException) {}
    }
    static void Plain(string path) {
        for (var dir = new DirectoryInfo(path); dir != null; dir = dir.Parent)
            if (dir.Exists && (dir.Attributes & FileAttributes.ReparsePoint) != 0)
                throw new IOException("Linked cache directory. Choose a local profile or remove the link at " + dir.FullName);
    }
    void Manifest() {
        using (var stream = Assembly.GetExecutingAssembly().GetManifestResourceStream("files"))
        using (var reader = new StreamReader(stream))
        using (var sha = SHA256.Create()) {
            string id = Hex(sha.ComputeHash(stream)).Substring(0, 24);
            stream.Position = 0;
            string version = reader.ReadLine();
            if (!System.Text.RegularExpressions.Regex.IsMatch(version, @"^\d+\.\d+\.\d+[-a-zA-Z0-9.]*$")) throw new InvalidDataException();
            folder = Path.Combine(root, version + "-" + id);
            string line;
            while ((line = reader.ReadLine()) != null) {
                var parts = line.Split('\t');
                var item = new Entry { name = parts[2], length = long.Parse(parts[1]), digest = parts[0] };
                if (item.name.Contains(":") || item.name.Contains("\\") || item.name.StartsWith("/") ||
                    Array.IndexOf(item.name.Split('/'), "..") >= 0) throw new InvalidDataException();
                files.Add(item);
                total += item.length;
            }
        }
    }
    bool Valid() {
        Plain(folder);
        if (!Directory.Exists(folder)) return false;
        long done = 0;
        var checkedDirs = new HashSet<string>();
        using (var sha = SHA256.Create()) foreach (var item in files) {
            var path = Path.Combine(folder, item.name);
            string parent = Path.GetDirectoryName(path);
            if (checkedDirs.Add(parent)) Plain(parent);
            var file = new FileInfo(path);
            if (!file.Exists || file.Length != item.length || (file.Attributes & FileAttributes.ReparsePoint) != 0) return false;
            using (var input = File.OpenRead(path)) if (Hex(sha.ComputeHash(input)) != item.digest) return false;
            done += item.length;
            Report("Checking installed files…", (int)(95 * done / total));
        }
        return true;
    }
    // Never follow directory links or delete an unknown file from a replaced cache.
    void Clean(string dir) {
        try {
            Plain(dir);
            var parents = new HashSet<string>();
            foreach (var item in files) {
                string path = Path.Combine(dir, item.name);
                string parent = Path.GetDirectoryName(path);
                Plain(parent);
                File.Delete(path);
                while (parent != dir) { parents.Add(parent); parent = Path.GetDirectoryName(parent); }
            }
            var ordered = new List<string>(parents);
            ordered.Sort((a,b) => b.Length.CompareTo(a.Length));
            foreach (string p in ordered) if (Directory.Exists(p)) Directory.Delete(p);
            Directory.Delete(dir);
        } catch (Exception e) { Log("Cleanup deferred: " + e.Message); }
    }
    void Install() {
        Plain(folder);
        long needed = total + files.Count * 4096L + 128L * 1024 * 1024;
        var disk = new DriveInfo(Path.GetPathRoot(root));
        if (disk.AvailableFreeSpace < needed)
            throw new IOException(String.Format("Free up space on {0} and retry. Need {1:F1} GB free, have {2:F1} GB.", disk.Name, needed/1e9, disk.AvailableFreeSpace/1e9));
        string suffix = Guid.NewGuid().ToString("N");
        string stage = Path.Combine(root, "new-" + suffix), old = Path.Combine(root, "old-" + suffix);
        Directory.CreateDirectory(stage);
        Plain(stage);
        Log("Extracting " + total + " bytes");
        try {
            long done = 0;
            byte[] buffer = new byte[131072];
            using (var source = File.OpenRead(exe))
            using (var archive = new ZipArchive(source, ZipArchiveMode.Read))
            using (var sha = SHA256.Create()) foreach (var item in files) {
                var entry = archive.GetEntry(item.name);
                if (entry == null || entry.Length != item.length) throw new InvalidDataException("Download the portable file again.");
                var path = Path.Combine(stage, item.name);
                Directory.CreateDirectory(Path.GetDirectoryName(path));
                using (var input = entry.Open())
                using (var output = new FileStream(path, FileMode.CreateNew, FileAccess.Write)) {
                    sha.Initialize();
                    long count = 0;
                    int n;
                    while ((n = input.Read(buffer, 0, buffer.Length)) > 0) {
                        count += n;
                        if (count > item.length) throw new InvalidDataException();
                        sha.TransformBlock(buffer, 0, n, buffer, 0);
                        output.Write(buffer, 0, n);
                        done += n;
                        int pc = (int)(100 * done / total);
                        Report("Extracting Polygate  ·  " + pc + "%", pc);
                    }
                    sha.TransformFinalBlock(buffer, 0, 0);
                    if (count != item.length || Hex(sha.Hash) != item.digest) throw new InvalidDataException("Damaged archive. Download Polygate again.");
                }
            }
            if (Directory.Exists(folder)) Directory.Move(folder, old);
            try { Directory.Move(stage, folder); }
            catch { if (Directory.Exists(old) && !Directory.Exists(folder)) Directory.Move(old, folder); throw; }
            if (Directory.Exists(old)) Clean(old);
        } finally { if (Directory.Exists(stage)) Clean(stage); }
    }
    void Run() {
        try {
            Plain(root);
            Directory.CreateDirectory(root);
            log = Path.Combine(root, "startup.log");
            Log("Launcher started");
            Manifest();
            Log("Checking " + Path.GetFileName(folder));
            bool repair = Array.Exists(Environment.GetCommandLineArgs(), a => a == "--repair") ||
                          (ModifierKeys & Keys.Shift) != 0;
            while (true) {
                try {
                    if (repair || !Valid()) Install();
                    Report("Starting the gateway…", 99);
                    Log("Starting Electron");
                    var start = new ProcessStartInfo(Path.Combine(folder, "Polygate.exe")) { WorkingDirectory = folder, UseShellExecute = false };
                    start.EnvironmentVariables["PORTABLE_EXECUTABLE_FILE"] = exe;
                    start.EnvironmentVariables["PORTABLE_EXECUTABLE_DIR"] = Path.GetDirectoryName(exe);
                    start.EnvironmentVariables["POLYGATE_PORTABLE_CACHE"] = folder;
                    if (minimized) start.Arguments = "--login-minimized";
                    using (var child = Process.Start(start)) {
                        // A tray-only login has no visible window to wait for.
                        if (minimized) { Log("Starting in the tray"); return; }
                        var watch = Stopwatch.StartNew();
                        while (!child.WaitForExit(150)) {
                            child.Refresh();
                            if (child.MainWindowHandle != IntPtr.Zero) { Log("Window ready"); return; }
                            if (watch.Elapsed.TotalSeconds > 45) {
                                Log("Window timeout");
                                MessageBox.Show("The window is taking longer than expected. Check the tray and startup log. If needed, exit Polygate and hold Shift while opening it to repair.\n\n" + log, Text);
                                return;
                            }
                        }
                        if (child.ExitCode != 0) throw new IOException("Polygate exited with code " + child.ExitCode);
                        Log("Process exited normally or switched to the open window");
                        return;
                    }
                } catch (Exception e) {
                    Log(e.ToString());
                    if (MessageBox.Show(e.Message + "\n\nClose any running Polygate windows and exit from the tray. Retry to repair the application files. Your settings will be kept.\n\n" + log,
                        "Polygate startup", MessageBoxButtons.RetryCancel, MessageBoxIcon.Error) != DialogResult.Retry) return;
                    repair = true;
                }
            }
        } catch (Exception e) {
            Log(e.ToString());
            MessageBox.Show(e.Message + "\n\nCheck that this folder is writable and download a fresh copy if needed.\n" + root, "Polygate startup");
        } finally { Invoke(new Action(Close)); }
    }
}
