using System;
using System.Collections.Generic;
using System.ComponentModel;
using System.Diagnostics;
using System.IO;
using System.Runtime.InteropServices;
using System.Text;

namespace Ocp.Build {
    public static class Arm64LocalBuild {
        const uint DirectoryTraverse = 2, CaseInsensitive = 64;
        const int ProcessDeviceMap = 23;
        const uint Suspended = 4, UnicodeEnvironment = 0x400, NoWindow = 0x08000000;

        [StructLayout(LayoutKind.Sequential)]
        struct UnicodeName { public ushort Length, MaximumLength; public IntPtr Buffer; }
        [StructLayout(LayoutKind.Sequential)]
        struct Attributes {
            public int Length;
            public IntPtr Root, Name;
            public uint Flags;
            public IntPtr Security, Quality;
        }
        [StructLayout(LayoutKind.Sequential)]
        struct StartupInfo {
            public int Size;
            public IntPtr Reserved, Desktop, Title;
            public uint X, Y, Width, Height, Columns, Rows, Fill, Flags;
            public ushort Show, ReservedSize;
            public IntPtr ReservedData, Input, Output, Error;
        }
        [StructLayout(LayoutKind.Sequential)]
        struct Child { public IntPtr Process, Thread; public int Id, ThreadId; }

        [DllImport("ntdll.dll")]
        static extern uint NtOpenDirectoryObject(out IntPtr directory, uint access, ref Attributes attributes);
        [DllImport("ntdll.dll")]
        static extern uint NtSetInformationProcess(IntPtr process, int kind, ref IntPtr directory, int size);
        [DllImport("kernel32.dll", CharSet=CharSet.Unicode, SetLastError=true)]
        static extern bool CreateProcessW(string application, StringBuilder command, IntPtr processAttributes,
            IntPtr threadAttributes, bool inheritHandles, uint flags, IntPtr environment, string cwd,
            ref StartupInfo startup, out Child child);
        [DllImport("kernel32.dll", SetLastError=true)]
        static extern uint ResumeThread(IntPtr thread);
        [DllImport("kernel32.dll")]
        static extern bool TerminateProcess(IntPtr process, uint code);
        [DllImport("kernel32.dll")]
        static extern bool CloseHandle(IntPtr handle);

        // Open the existing Windows system DOS device directory read-only.
        // No symbolic links, drive letters or session settings are changed.
        static IntPtr OpenSystemDrives() {
            const string path = @"\GLOBAL??";
            var name = new UnicodeName { Length=(ushort)(path.Length*2),
                MaximumLength=(ushort)(path.Length*2+2), Buffer=Marshal.StringToHGlobalUni(path) };
            var attr = new Attributes { Length=Marshal.SizeOf(typeof(Attributes)), Flags=CaseInsensitive };
            try {
                attr.Name = Marshal.AllocHGlobal(Marshal.SizeOf(typeof(UnicodeName)));
                Marshal.StructureToPtr(name, attr.Name, false);
                IntPtr directory;
                uint status = NtOpenDirectoryObject(out directory, DirectoryTraverse, ref attr);
                if (status != 0) throw new InvalidOperationException("Cannot open system drive view: " + status.ToString("X8"));
                return directory;
            } finally {
                Marshal.FreeHGlobal(attr.Name);
                Marshal.FreeHGlobal(name.Buffer);
            }
        }

        // The optional .cmd entry point protects Windows PowerShell startup too.
        // Only use the build or smoke test in this release directory.
        static int Main(string[] args) {
            if (args.Length == 0) return 2;
            bool smoke = args.Length > 1 && args[1] == "--test-editor";
            string script = Path.GetFullPath(Path.Combine(args[0],
                smoke ? "Test-OcpGodotArm64DriveIsolation.ps1" : "build_windows_portable.ps1"));
            var command = new StringBuilder("-NoProfile -NonInteractive -File ");
            AppendArgument(command, script);
            if (!smoke) command.Append(" -Arch arm64");
            for (int i = smoke ? 2 : 1; i < args.Length; i++) {
                command.Append(' ');
                AppendArgument(command, args[i]);
            }
            var ps = new ProcessStartInfo(Path.Combine(Environment.SystemDirectory,
                @"WindowsPowerShell\v1.0\powershell.exe"), command.ToString());
            ps.WorkingDirectory = Environment.CurrentDirectory;
            ps.UseShellExecute = false;
            ps.EnvironmentVariables["OCP_ARM64_SYSTEM_DRIVES"] = "1";
            using (Process process = Start(ps)) {
                process.WaitForExit();
                return process.ExitCode;
            }
        }

        static void AppendArgument(StringBuilder command, string value) {
            // File paths cannot contain quotes. Double trailing backslashes
            // before the closing quote per Windows argument parsing rules.
            if (value.Contains("\"")) throw new ArgumentException("Unexpected quote in build argument");
            command.Append('"').Append(value);
            command.Append('\\', value.Length - value.TrimEnd('\\').Length).Append('"');
        }

        public static Process Start(ProcessStartInfo info) {
            var entries = new List<string>();
            foreach (string key in info.EnvironmentVariables.Keys)
                entries.Add(key + "=" + info.EnvironmentVariables[key]);
            entries.Sort(StringComparer.OrdinalIgnoreCase);
            var command = new StringBuilder("\"" + info.FileName + "\" " + info.Arguments);
            var startup = new StartupInfo { Size=Marshal.SizeOf(typeof(StartupInfo)) };
            IntPtr directory = OpenSystemDrives(), environment = IntPtr.Zero;
            try {
                environment = Marshal.StringToHGlobalUni(String.Join("\0", entries) + "\0");
                // Set the child's drive view before its first instruction. Changing
                // the parent's map does not reliably propagate to a Windows child.
                Child child;
                if (!CreateProcessW(info.FileName, command, IntPtr.Zero, IntPtr.Zero, !info.CreateNoWindow,
                    Suspended | UnicodeEnvironment | (info.CreateNoWindow ? NoWindow : 0), environment, info.WorkingDirectory,
                    ref startup, out child)) throw new Win32Exception(Marshal.GetLastWin32Error());

                Process process = null;
                try {
                    uint status = NtSetInformationProcess(child.Process, ProcessDeviceMap, ref directory, IntPtr.Size);
                    if (status != 0) throw new InvalidOperationException("Cannot isolate build drive view: " + status.ToString("X8"));
                    process = Process.GetProcessById(child.Id);
                    // Retain a managed handle even if the process exits immediately.
                    if (process.Handle == IntPtr.Zero) throw new InvalidOperationException("Missing process handle");
                    uint previous = ResumeThread(child.Thread);
                    if (previous == UInt32.MaxValue) throw new Win32Exception(Marshal.GetLastWin32Error());
                    if (previous != 1) throw new InvalidOperationException("Unexpected build process state");
                    return process;
                } catch {
                    TerminateProcess(child.Process, 1);
                    if (process != null) process.Dispose();
                    throw;
                } finally {
                    CloseHandle(child.Thread);
                    CloseHandle(child.Process);
                }
            } finally {
                CloseHandle(directory);
                Marshal.FreeHGlobal(environment);
            }
        }
    }
}
