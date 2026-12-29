# The app the protocol's scenarios (scripts/conformance.mjs) operate on Windows: the twin of driver-linux/test/fixture.py,
# with the same labels, roles and behaviour. It builds two programs from the same WinForms code, conformance.exe and
# front.exe (their names are the apps' names), starts "Conformance" and then "Front", which is in front, side by side, and
# returns once both windows are there. pi-phone's fork (PP-693).
#
#   powershell -File driver-windows/test/fixture.ps1   (Windows PowerShell 5.1: PowerShell 7 makes no programs)
$ErrorActionPreference = 'Stop'
$code = @'
using System;
using System.Drawing;
using System.Windows.Forms;

public static class Fixture {
	[STAThread]
	public static void Main(string[] args) {
		string title = args.Length > 0 ? args[0] : "Conformance";
		bool front = title == "Front";
		Application.EnableVisualStyles();
		var form = new Form {
			Text = title, Width = 460, Height = 680, StartPosition = FormStartPosition.Manual,
			Location = front ? new Point(560, 40) : new Point(40, 40),
		};
		if (front) form.BackColor = Color.Red;
		var name = new TextBox { AccessibleName = "Name", Width = 400 };
		var secret = new TextBox { AccessibleName = "Secret", UseSystemPasswordChar = true, Width = 400 };
		var shout = new CheckBox { Text = "Shout" };
		var greet = new Button { Text = "Greet", Width = 400 };
		var greeting = new Label { Text = "Nobody greeted yet", AutoSize = true };
		var colour = new ComboBox { AccessibleName = "Colour", DropDownStyle = ComboBoxStyle.DropDownList, Width = 400 };
		colour.Items.AddRange(new object[] { "Red", "Green", "Blue" });
		colour.SelectedIndex = 0;
		var againOne = new Button { Text = "Again" };
		var againTwo = new Button { Text = "Again" };
		var off = new Button { Text = "Off", Enabled = false };
		var pressed = new Label { Text = "Pressed 0", AutoSize = true };
		var notes = new TextBox { AccessibleName = "Notes", Multiline = true, Width = 400, Height = 60 };
		var rows = new ListBox { AccessibleName = "Rows", Width = 400, Height = 120 };
		for (int at = 1; at <= 60; at++) rows.Items.Add("Row " + at);
		int count = 0;
		greet.Click += (sender, e) => {
			string words = "Hello, " + name.Text + "!";
			greeting.Text = shout.Checked ? words.ToUpper() : words;
		};
		EventHandler again = (sender, e) => { count++; pressed.Text = "Pressed " + count; };
		againOne.Click += again;
		againTwo.Click += again;
		// A classic menu bar: its items are taken without opening it, as GTK's are on Linux.
		var menu = new MainMenu();
		var file = new MenuItem("File");
		file.MenuItems.Add(new MenuItem("Clear", (sender, e) => { name.Text = ""; greeting.Text = "Cleared"; }));
		menu.MenuItems.Add(file);
		form.Menu = menu;
		var panel = new FlowLayoutPanel {
			Dock = DockStyle.Fill, FlowDirection = FlowDirection.TopDown, WrapContents = false, AutoScroll = true,
		};
		panel.Controls.AddRange(new Control[] { name, secret, shout, greet, greeting, colour, againOne, againTwo, off, pressed, notes, rows });
		form.Controls.Add(panel);
		Application.Run(form);
	}
}
'@
$folder = Join-Path ([IO.Path]::GetTempPath()) 'computer-use-fixture'
New-Item -ItemType Directory -Force $folder | Out-Null
$conformance = Join-Path $folder 'conformance.exe'
$front = Join-Path $folder 'front.exe'
Add-Type -TypeDefinition $code -Language CSharp -OutputAssembly $conformance -OutputType WindowsApplication `
	-ReferencedAssemblies System.Windows.Forms, System.Drawing
Copy-Item -Force $conformance $front

function Start-Window($program, $title) {
	$process = Start-Process -FilePath $program -ArgumentList $title -PassThru
	$deadline = (Get-Date).AddSeconds(30)
	while ($process.MainWindowHandle -eq 0) {
		if ((Get-Date) -gt $deadline) { throw "the window $title did not open" }
		Start-Sleep -Milliseconds 100
		$process.Refresh()
	}
	$process
}
$null = Start-Window $conformance 'Conformance'
$null = Start-Window $front 'Front'
Start-Sleep -Milliseconds 500
"ready: Conformance and Front"
