using System;
using System.Diagnostics;
using System.IO;
using System.Runtime.InteropServices;
using System.Text;

namespace Heed.Keyboard {
    // The only boundary that invokes user32. Never used by the no-input suite.
    public sealed class Win32Boundary : Boundary, IDisposable {
        readonly Target target;
        readonly Stopwatch timer = Stopwatch.StartNew();
        Process process;
        public Win32Boundary(Target target) { this.target = target; }
        public long Milliseconds { get { return timer.ElapsedMilliseconds; } }
        [StructLayout(LayoutKind.Sequential)] struct KeyboardInput { public ushort vk, scan; public uint flags, time; public UIntPtr extra; }
        [StructLayout(LayoutKind.Sequential)] struct MouseInput { public int x, y; public uint data, flags, time; public UIntPtr extra; }
        [StructLayout(LayoutKind.Explicit)] struct Payload { [FieldOffset(0)] public KeyboardInput keyboard; [FieldOffset(0)] public MouseInput mouse; }
        [StructLayout(LayoutKind.Sequential)] struct Input { public uint type; public Payload payload; }
        [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr hwnd, out uint pid);
        [DllImport("user32.dll")] static extern IntPtr GetForegroundWindow();
        [DllImport("user32.dll")] static extern bool IsWindow(IntPtr hwnd);
        [DllImport("user32.dll")] static extern short GetAsyncKeyState(int key);
        [DllImport("user32.dll", SetLastError=true)] static extern uint SendInput(uint count, Input[] inputs, int size);
        [DllImport("kernel32.dll")] static extern uint GetCurrentThreadId();
        [DllImport("user32.dll")] static extern IntPtr GetThreadDesktop(uint thread);
        [DllImport("user32.dll", SetLastError=true)] static extern IntPtr OpenInputDesktop(uint flags, bool inherit, uint access);
        [DllImport("user32.dll")] static extern bool CloseDesktop(IntPtr desktop);
        [DllImport("user32.dll", CharSet=CharSet.Unicode, SetLastError=true)]
        static extern bool GetUserObjectInformation(IntPtr handle, int index, StringBuilder text, int bytes, out int needed);
        static string DesktopName(IntPtr desktop) {
            if (desktop == IntPtr.Zero) return null;
            var name = new StringBuilder(256);
            int needed;
            return GetUserObjectInformation(desktop, 2, name, 512, out needed) ? name.ToString() : null;
        }
        static bool InputDesktopAccessible() {
            // An inaccessible/inactive input desktop must not look like 254
            // released keys. This still does not prove session isolation.
            IntPtr input = OpenInputDesktop(0, false, 1); // DESKTOP_READOBJECTS
            if (input == IntPtr.Zero) return false;
            try {
                string expected = DesktopName(input);
                return expected != null && expected == DesktopName(GetThreadDesktop(GetCurrentThreadId()));
            } finally { CloseDesktop(input); }
        }
        public Observation Observe() {
            var value = new Observation { Marker = File.Exists(Path.Combine(target.Root, ".owned-gui-profile")) };
            if (!value.Marker) return value;
            if (process == null) {
                process = Process.GetProcessById(target.Pid);
                IntPtr held = process.Handle;
            }
            process.Refresh();
            value.Alive = !process.HasExited;
            value.Pid = process.Id;
            if (!value.Alive) return value;
            value.Path = process.MainModule.FileName;
            value.CreatedTicks = process.StartTime.ToUniversalTime().Ticks;
            IntPtr window = process.MainWindowHandle;
            value.Window = window.ToInt64();
            value.WindowValid = IsWindow(window);
            uint owner;
            GetWindowThreadProcessId(window, out owner);
            value.Owner = checked((int)owner);
            value.InputDesktop = InputDesktopAccessible();
            value.Foreground = GetForegroundWindow().ToInt64();
            return value;
        }
        public bool IsDown(int key) { return (GetAsyncKeyState(key) & 0x8000) != 0; }
        public Receipt Send(Stroke[] batch) {
            int size = Marshal.SizeOf(typeof(Input));
            if (size != (IntPtr.Size == 8 ? 40 : 28)) throw new InvalidOperationException("Unexpected INPUT layout");
            var inputs = new Input[batch.Length];
            for (int i = 0; i < batch.Length; i++) inputs[i] = new Input { type = 1,
                payload = new Payload { keyboard = new KeyboardInput { vk = batch[i].Key, flags = batch[i].Up ? 2u : 0u } } };
            uint sent = SendInput((uint)inputs.Length, inputs, size);
            return new Receipt(sent, sent == inputs.Length ? 0 : Marshal.GetLastWin32Error());
        }
        public void Dispose() { if (process != null) process.Dispose(); }
    }
}
