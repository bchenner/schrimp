# The hand of a user on Windows: reads one command per line, answers each with one line.
param([string]$Title)
Add-Type -ReferencedAssemblies System.Drawing, System.Windows.Forms -TypeDefinition @'
using System; using System.Drawing; using System.Runtime.InteropServices; using System.Text; using System.Threading;
public static class Hand {
  [StructLayout(LayoutKind.Sequential)] public struct P { public int X, Y; }
  [StructLayout(LayoutKind.Sequential)] public struct R { public int L, T, Rr, B; }
  [StructLayout(LayoutKind.Sequential)] struct M { public int dx, dy, data; public uint flags, time; public IntPtr extra; }
  [StructLayout(LayoutKind.Sequential)] struct K { public ushort vk, scan; public uint flags, time; public IntPtr extra; }
  [StructLayout(LayoutKind.Explicit)] struct U { [FieldOffset(0)] public M m; [FieldOffset(0)] public K k; }
  [StructLayout(LayoutKind.Sequential)] struct I { public uint type; public U u; }
  [DllImport("user32.dll")] static extern bool SetProcessDpiAwarenessContext(IntPtr c);
  [DllImport("user32.dll", CharSet=CharSet.Unicode)] static extern IntPtr FindWindowW(string c, string t);
  [DllImport("user32.dll", CharSet=CharSet.Unicode)] static extern int GetWindowTextW(IntPtr w, StringBuilder s, int n);
  [DllImport("user32.dll")] static extern bool ClientToScreen(IntPtr w, ref P p);
  [DllImport("user32.dll")] static extern bool GetClientRect(IntPtr w, out R r);
  [DllImport("user32.dll")] static extern bool GetWindowRect(IntPtr w, out R r);
  [DllImport("user32.dll")] static extern bool SetWindowPos(IntPtr w, IntPtr a, int x, int y, int cx, int cy, uint f);
  [DllImport("user32.dll")] static extern bool SetForegroundWindow(IntPtr w);
  [DllImport("user32.dll")] static extern bool SetCursorPos(int x, int y);
  [DllImport("user32.dll")] static extern bool PostMessageW(IntPtr w, uint m, IntPtr a, IntPtr b);
  [DllImport("user32.dll", SetLastError=true)] static extern uint SendInput(uint n, I[] i, int size);
  static IntPtr w;
  public static string Find(string title) {
    SetProcessDpiAwarenessContext(new IntPtr(-4));
    for (int i = 0; i < 100 && w == IntPtr.Zero; i++) { w = FindWindowW(null, title); Thread.Sleep(100); }
    SetForegroundWindow(w);
    return w == IntPtr.Zero ? "no window" : "ok";
  }
  static void Mouse(uint flags, int data) { var i = new I[1]; i[0].type = 0; i[0].u.m.flags = flags; i[0].u.m.data = data; if (SendInput(1, i, Marshal.SizeOf(typeof(I))) != 1) throw new Exception("SendInput: " + Marshal.GetLastWin32Error()); }
  static void Key(ushort vk, ushort scan, uint flags) { var i = new I[1]; i[0].type = 1; i[0].u.k.vk = vk; i[0].u.k.scan = scan; i[0].u.k.flags = flags; if (SendInput(1, i, Marshal.SizeOf(typeof(I))) != 1) throw new Exception("SendInput: " + Marshal.GetLastWin32Error()); }
  public static void Move(int x, int y) { var p = new P { X = x, Y = y }; ClientToScreen(w, ref p); SetCursorPos(p.X, p.Y); }
  public static void Down(int b) { Mouse(b == 0 ? 2u : b == 2 ? 8u : 32u, 0); }
  public static void Up(int b) { Mouse(b == 0 ? 4u : b == 2 ? 16u : 64u, 0); }
  public static void Wheel(int n) { Mouse(0x800, -120 * n); }
  public static void KeyDown(ushort vk) { Key(vk, 0, 0); }
  public static void KeyUp(ushort vk) { Key(vk, 0, 2); }
  public static void Text(string s) { foreach (char c in s) { Key(0, c, 4); Key(0, c, 6); } }
  public static void Size(int width, int height) { R o, c; GetWindowRect(w, out o); GetClientRect(w, out c); SetWindowPos(w, IntPtr.Zero, 0, 0, width + o.Rr - o.L - c.Rr, height + o.B - o.T - c.B, 0x16); }
  public static void Close() { PostMessageW(w, 0x112, new IntPtr(0xF060), IntPtr.Zero); }
  public static string TitleNow() { var s = new StringBuilder(200); GetWindowTextW(w, s, 200); return s.ToString(); }
  public static void Shot(string to) {
    R c; GetClientRect(w, out c); var p = new P(); ClientToScreen(w, ref p);
    using (var b = new Bitmap(c.Rr, c.B, System.Drawing.Imaging.PixelFormat.Format32bppRgb)) { using (var g = Graphics.FromImage(b)) g.CopyFromScreen(p.X, p.Y, 0, 0, b.Size); b.Save(to, System.Drawing.Imaging.ImageFormat.Bmp); }
  }
}
'@
[Console]::InputEncoding = [Console]::OutputEncoding = New-Object System.Text.UTF8Encoding $false
$vk = @{ Shift = 0x10; Control = 0x11; Alt = 0x12; Enter = 0x0D; Escape = 0x1B; ArrowLeft = 0x25; F5 = 0x74; Backspace = 8; Delete = 0x2E }
function Get-Code($name) { if ($vk.ContainsKey($name)) { $vk[$name] } else { [int][char]$name.ToUpper()[0] } }
[Console]::Out.WriteLine([Hand]::Find($Title))
while ($null -ne ($line = [Console]::In.ReadLine())) {
  $what, $rest = $line -split ' ', 2
  $n = @($rest -split ' ')
  $answer = 'ok'
  try {
    switch ($what) {
      'move' { [Hand]::Move([int]$n[0], [int]$n[1]) }
      'down' { [Hand]::Down([int]$n[0]) }
      'up' { [Hand]::Up([int]$n[0]) }
      'wheel' { [Hand]::Wheel([int]$n[0]) }
      'keydown' { [Hand]::KeyDown((Get-Code $n[0])) }
      'keyup' { [Hand]::KeyUp((Get-Code $n[0])) }
      'text' { [Hand]::Text($rest) }
      'size' { [Hand]::Size([int]$n[0], [int]$n[1]) }
      'close' { [Hand]::Close() }
      'title' { $answer = [Hand]::TitleNow() }
      'shot' { [Hand]::Shot($rest) }
      'copy' { Set-Clipboard -Value ([IO.File]::ReadAllText($rest)) }
      'paste' { [IO.File]::WriteAllText($rest, (Get-Clipboard -Raw)) }
      default { $answer = "unknown: $line" }
    }
  } catch { $answer = "failed: $_" }
  [Console]::Out.WriteLine($answer)
}
