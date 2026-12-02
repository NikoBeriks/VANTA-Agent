Add-Type -AssemblyName System.Windows.Forms
Add-Type -AssemblyName System.Drawing

$form = New-Object System.Windows.Forms.Form
$form.Text = 'Giga Harness UIA fixture'
$form.Width = 430
$form.Height = 185
$form.TopMost = $true
$form.ShowInTaskbar = $false
$form.StartPosition = 'Manual'
$form.Left = 24
$form.Top = 24

$edit = New-Object System.Windows.Forms.TextBox
$edit.Name = 'fixture_edit'
$edit.AccessibleName = 'Fixture edit'
$edit.Top = 12
$edit.Left = 12
$edit.Width = 360
$form.Controls.Add($edit)

$secret = New-Object System.Windows.Forms.TextBox
$secret.Name = 'fixture_secret'
$secret.AccessibleName = 'Secret must stay hidden'
$secret.UseSystemPasswordChar = $true
$secret.Text = 'UIA-test-secret'
$secret.Top = 44
$secret.Left = 12
$secret.Width = 360
$form.Controls.Add($secret)

$button = New-Object System.Windows.Forms.Button
$button.Name = 'fixture_apply'
$button.Text = 'Fixture apply'
$button.AccessibleName = 'Fixture apply'
$button.Top = 76
$button.Left = 12
$button.Width = 160
$button.Add_Click({ $form.Text = $edit.Text })
$form.Controls.Add($button)

$other = New-Object System.Windows.Forms.Form
$other.Text = 'Giga Harness other fixture'
$other.Width = 270
$other.Height = 115
$other.StartPosition = 'Manual'
$other.Left = 500
$other.Top = 24
$other.ShowInTaskbar = $false
$other.TopMost = $true
$otherButton = New-Object System.Windows.Forms.Button
$otherButton.Text = 'Other window apply'
$otherButton.AccessibleName = 'Other window apply'
$otherButton.Width = 160
$otherButton.Left = 12
$otherButton.Top = 12
$otherButton.Add_Click({ $other.Text = 'Wrong window was modified' })
$other.Controls.Add($otherButton)
$form.Add_Shown({ $other.Show(); $form.Activate() })

[System.Windows.Forms.Application]::Run($form)

