# Installs the app and uses it: opens an archive and takes a picture, then clicks the entries in
# Explorer's right-click menu. At the end it checks that uninstalling leaves nothing behind.
$ErrorActionPreference = "Stop"
New-Item -ItemType Directory -Force shots | Out-Null
# Every key the installer touches, and the ones above them, as far as they are there.
function Get-Keys {
    $subkeys = Select-String -Path packaging\windows\boomzip.iss -Pattern 'Subkey: "([^"]+)"' |
        ForEach-Object { $_.Matches[0].Groups[1].Value } | Sort-Object -Unique
    $subkeys | Where-Object { Test-Path -LiteralPath "HKCU:\$_" }
}
$before = @(Get-Keys)
$arch = "$([Runtime.InteropServices.RuntimeInformation]::OSArchitecture)".ToLower()
$installer = (Get-Item "dist\*-windows-$arch-setup.exe").FullName
Start-Process $installer -ArgumentList "/VERYSILENT", "/CURRENTUSER", "/LOG=$PWD\shots\install.txt" -Wait
$folder = "$env:LOCALAPPDATA\Programs\boomzip"
$bin = "$folder\boomzip.exe"
if (-not (Test-Path $bin)) { throw "not installed" }
if ((Get-FileHash $bin).Hash -ne (Get-FileHash "dist\windows\$arch\boomzip.exe").Hash) { throw "the wrong one" }
Get-ChildItem $folder, dist | Out-String | Set-Content shots\size.txt

& "$folder\boomzip.com" zip shots\sample.zip src README.md
if ($LASTEXITCODE) { throw "the command failed" }
$info = (Get-Item $bin).VersionInfo
if (-not $info.ProductVersion) { throw "no version" }

$app = Start-Process $bin -ArgumentList "shots\sample.zip" -PassThru
Start-Sleep 8
if ($app.HasExited) { throw "the app ended with $($app.ExitCode)" }
$app.Refresh()
# The title is gone once the app has ended.
$title = $app.MainWindowTitle
"memory: $($app.WorkingSet64), window: $title" | Tee-Object shots\memory.txt
Add-Type -AssemblyName System.Windows.Forms, System.Drawing
$area = [System.Windows.Forms.SystemInformation]::VirtualScreen
$picture = New-Object System.Drawing.Bitmap $area.Width, $area.Height
[System.Drawing.Graphics]::FromImage($picture).CopyFromScreen($area.Location, [System.Drawing.Point]::Empty, $area.Size)
$picture.Save("$PWD\shots\list.png")
Stop-Process $app
if ($title -ne "sample.zip") { throw "the archive was not opened" }

# An update as the app starts it: the installer waits for the app to end, then starts it again.
$app = Start-Process $bin -PassThru
Start-Sleep 4
$update = Start-Process $installer -ArgumentList "/SILENT", "/NORESTART", "/UPDATE=1", "/CURRENTUSER", "/LOG=$PWD\shots\update.txt" -PassThru
Start-Sleep 5
if ($update.HasExited) { throw "the update did not wait" }
Stop-Process $app
if (-not $update.WaitForExit(60000)) { throw "the update never ended" }
Start-Sleep 5
$new = @(Get-Process boomzip -ErrorAction SilentlyContinue)
if ($new.Count -ne 1 -or $new[0].Id -eq $app.Id) { throw "boomzip was not started again" }
$new | Stop-Process
Start-Sleep 1

function Wait-For($path) {
    foreach ($i in 1..60) {
        if ((Test-Path $path) -and -not (Get-Process boomzip -ErrorAction SilentlyContinue)) { return }
        Start-Sleep -Milliseconds 500
    }
    Get-ChildItem -Recurse $work | Out-String | Write-Host
    throw "$path is missing, or the window stayed open"
}
$work = New-Item -ItemType Directory "$env:TEMP\menu test"
Copy-Item shots\sample.zip "$work\a b.zip"
$shell = New-Object -ComObject Shell.Application
$shell.Namespace("$work").ParseName("a b.zip").InvokeVerb("boomzip.extract")
Wait-For "$work\a b\README.md"
$shell.Namespace("$work").ParseName("a b").InvokeVerb("boomzip.compress")
Wait-For "$work\a b 2.zip"
# What "Send to" does, with several items.
Start-Process $bin -ArgumentList "--compress", "`"$work\a b`"", "`"$work\a b.zip`""
Wait-For "$work\Archive.zip"

Start-Process "$folder\unins000.exe" -ArgumentList "/VERYSILENT", "/LOG=$PWD\shots\uninstall.txt" -Wait
Start-Sleep 3
$left = @(Get-Keys | Where-Object { $_ -notin $before })
$left += @($folder, "$env:APPDATA\boomzip") | Where-Object { Test-Path $_ }
if ($left) { throw "left behind: $left" }
