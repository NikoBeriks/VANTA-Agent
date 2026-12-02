param(
    [int]$ConsentPid,
    [string]$ConsentTitle,
    [ValidateSet('Yes', 'No')][string]$Decision
)

$ErrorActionPreference = 'Stop'
if ($ConsentPid) {
    Add-Type @'
using System;
using System.Runtime.InteropServices;
using System.Text;
public static class VisionFixtureConsent {
    private delegate bool WindowVisitor(IntPtr hwnd, IntPtr unused);
    [DllImport("user32.dll")] private static extern bool EnumWindows(WindowVisitor visitor, IntPtr unused);
    [DllImport("user32.dll")] private static extern uint GetWindowThreadProcessId(IntPtr hwnd, out uint pid);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] private static extern int GetWindowText(IntPtr hwnd, StringBuilder value, int capacity);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] private static extern int GetClassName(IntPtr hwnd, StringBuilder value, int capacity);
    [DllImport("user32.dll")] private static extern IntPtr GetDlgItem(IntPtr hwnd, int id);
    [DllImport("user32.dll")] private static extern bool IsWindowEnabled(IntPtr hwnd);
    [DllImport("user32.dll")] private static extern bool PostMessage(IntPtr hwnd, uint message, IntPtr wparam, IntPtr lparam);
    public static bool Select(uint expectedPid, string title, int buttonId) {
        bool posted = false;
        EnumWindows((hwnd, unused) => {
            uint owner;
            GetWindowThreadProcessId(hwnd, out owner);
            if (owner != expectedPid) return true;
            var value = new StringBuilder(160);
            GetClassName(hwnd, value, value.Capacity);
            if (value.ToString() != "#32770") return true;
            GetWindowText(hwnd, value, value.Capacity);
            if (!String.Equals(value.ToString(), title, StringComparison.Ordinal)) return true;
            var button = GetDlgItem(hwnd, buttonId);
            if (button == IntPtr.Zero || !IsWindowEnabled(button)) return true;
            posted = PostMessage(hwnd, 0x0111, (IntPtr)buttonId, button);
            return !posted;
        }, IntPtr.Zero);
        return posted;
    }
}
'@
    $buttonId = if ($Decision -eq 'Yes') { 6 } else { 7 }
    $deadline = [DateTime]::UtcNow.AddSeconds(12)
    do {
        if ([VisionFixtureConsent]::Select($ConsentPid, $ConsentTitle, $buttonId)) { return }
        Start-Sleep -Milliseconds 100
    } while ([DateTime]::UtcNow -lt $deadline)
    throw 'The expected image-transfer dialog did not appear'
}

Add-Type -AssemblyName System.Windows.Forms
Add-Type -AssemblyName System.Drawing
Add-Type @'
using System.Runtime.InteropServices;
public static class VisionFixtureDpi {
    [DllImport("user32.dll")]
    public static extern bool SetProcessDPIAware();
}
'@
[void][VisionFixtureDpi]::SetProcessDPIAware()
$form = [System.Windows.Forms.Form]::new()
$form.AutoScaleMode = 'None'
$form.FormBorderStyle = 'None'
$form.StartPosition = 'Manual'
$form.Bounds = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds
$form.TopMost = $true
$form.BackColor = [System.Drawing.Color]::FromArgb(19, 31, 43)
$form.Text = 'Giga Vision acceptance fixture'
$width = $form.ClientSize.Width
$height = $form.ClientSize.Height
$buttons = @(
    @{ Name = 'red'; Color = [System.Drawing.Color]::FromArgb(208, 38, 48); Left = 0.13; Top = 0.58 }
    @{ Name = 'green'; Color = [System.Drawing.Color]::FromArgb(26, 176, 67); Left = 0.61; Top = 0.20 }
    @{ Name = 'blue'; Color = [System.Drawing.Color]::FromArgb(33, 99, 222); Left = 0.60; Top = 0.61 }
)
foreach ($button in $buttons) {
    $button.Rect = [System.Drawing.Rectangle]::new(
        [int]($width * $button.Left), [int]($height * $button.Top),
        [int]($width * 0.24), [int]($height * 0.19))
}
$form.Add_Paint({
    param($sender, $eventArgs)
    foreach ($button in $buttons) {
        $brush = [System.Drawing.SolidBrush]::new($button.Color)
        try { $eventArgs.Graphics.FillRectangle($brush, $button.Rect) }
        finally { $brush.Dispose() }
    }
})
$form.Add_MouseClick({
    param($sender, $eventArgs)
    foreach ($button in $buttons) {
        if ($button.Rect.Contains($eventArgs.Location)) {
            $form.Text = 'Giga Vision acceptance result ' + $button.Name
            return
        }
    }
    $form.Text = 'Giga Vision acceptance result outside'
})
[System.Windows.Forms.Application]::Run($form)
