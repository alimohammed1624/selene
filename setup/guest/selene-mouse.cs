// SPDX-License-Identifier: MIT
// Part of selene-apps.exe. Moves the mouse from inside the desktop session while Windows is
// shown in Moonlight. Remote Desktop can send movement too, but marks it with a flag that some
// games don't accept, for example those made with Godot. QEMU passes what arrives at this
// address on to the socket mouse.sock of the VM, where stream/src/rdp.rs waits for us.
using System;
using System.IO;
using System.Net.Sockets;
using System.Runtime.InteropServices;
using System.Threading;

static class SeleneMouse
{
    const string Host = "10.0.2.100";
    const int Port = 47123;

    public static void Listen()
    {
        new Thread(Serve) { IsBackground = true }.Start();
    }

    static void Serve()
    {
        for (; ; Thread.Sleep(2000))
        {
            try
            {
                using (var line = new TcpClient(Host, Port))
                {
                    line.NoDelay = true;
                    Follow(line.GetStream());
                }
            }
            catch (IOException) { }
            catch (SocketException) { }     // this VM was started by an older Selene
        }
    }

    // Each line is a movement, right and down in steps of the mouse, or the question whether we are here.
    static void Follow(Stream stream)
    {
        var lines = new StreamReader(stream);
        string line;
        while ((line = lines.ReadLine()) != null)
        {
            if (line == "?") { stream.WriteByte((byte)'!'); continue; }
            string[] parts = line.Split(' ');
            int right, down;
            if (parts.Length != 2 || !int.TryParse(parts[0], out right) || !int.TryParse(parts[1], out down)) continue;
            var move = new MouseInput { X = right, Y = down, Flags = 1 /* MOUSEEVENTF_MOVE */ };
            SendInput(1, new[] { move }, Marshal.SizeOf(move));
        }
    }

    // INPUT with a MOUSEINPUT, as 64-bit Windows lays them out. Type 0 is the mouse.
    [StructLayout(LayoutKind.Sequential)]
    struct MouseInput { public int Type, Padding, X, Y, Data, Flags, Time; public IntPtr Extra; }

    [DllImport("user32.dll")] static extern uint SendInput(uint count, MouseInput[] inputs, int size);
}
