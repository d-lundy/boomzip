# Builds an installer and a portable ZIP in dist for x64 and for ARM64, and prints sizes. Needs
# Inno Setup 6, and Visual Studio's C++ tools for both. For one of them only: -Arch x64
param([ValidateSet("x64", "arm64")][string[]]$Arch = @("x64", "arm64"))
$ErrorActionPreference = "Stop"
$PSNativeCommandUseErrorActionPreference = $true
Set-Location "$PSScriptRoot\.."
$version = (Select-String -Path Cargo.toml -Pattern '^version = "(.*)"').Matches[0].Groups[1].Value
$targets = @{ x64 = "x86_64-pc-windows-msvc"; arm64 = "aarch64-pc-windows-msvc" }

if (Test-Path dist) { Remove-Item -Recurse dist }
foreach ($one in $Arch) {
    $target = $targets[$one]
    $to = "dist\windows\$one"
    New-Item -ItemType Directory $to | Out-Null
    rustup target add $target
    # Windows can't have one program that is both a window and a command, so there are two. Typing
    # "boomzip" starts the .com file.
    cargo build --release --locked --target $target
    Copy-Item "target\$target\release\boomzip.exe" "$to\boomzip.exe"
    cargo build --release --locked --no-default-features --target $target --target-dir target\command
    Copy-Item "target\command\$target\release\boomzip.exe" "$to\boomzip.com"
    Copy-Item NOTICE "$to\NOTICE.txt"
    Copy-Item LICENSE "$to\LICENSE.txt"
}

$iscc = @("$env:LOCALAPPDATA\Programs\Inno Setup 6\ISCC.exe", "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe") |
    Where-Object { Test-Path $_ } | Select-Object -First 1
if (-not $iscc) { throw "Inno Setup 6 is not installed" }
# An x64 PC can't run the ARM64 program, but the other way round works. If boomzip can't make the
# ZIP itself, Windows' own tar does.
$tool = if ($Arch -contains "x64") { "x64" } elseif ($env:PROCESSOR_ARCHITECTURE -eq "ARM64") { "arm64" }
# In KB of 1024 bytes: 10, 3, 6 and 6 MB.
$limits = [ordered]@{ "boomzip.exe" = 9765; "boomzip.com" = 2929; "setup" = 5859; "zip" = 5859 }
$tooLarge = @()
foreach ($one in $Arch) {
    $from = "dist\windows\$one"
    $name = "dist\boomzip-$version-windows-$one"
    & $iscc /Qp "/DVersion=$version" "/DArch=$one" packaging\windows\boomzip.iss
    if ($tool) {
        & "dist\windows\$tool\boomzip.com" zip --best "$name.zip" "$from\boomzip.exe" "$from\boomzip.com" "$from\LICENSE.txt" "$from\NOTICE.txt"
    } else {
        & "$env:SystemRoot\System32\tar.exe" -a -c -f "$name.zip" -C $from boomzip.exe boomzip.com LICENSE.txt NOTICE.txt
    }
    $files = @{
        "boomzip.exe" = "$from\boomzip.exe"; "boomzip.com" = "$from\boomzip.com"
        "setup" = "$name-setup.exe"; "zip" = "$name.zip"
    }
    foreach ($kind in $limits.Keys) {
        $size = [math]::Ceiling((Get-Item $files[$kind]).Length / 1024)
        "$one ${kind}: $size KB, limit $($limits[$kind]) KB"
        if ($size -gt $limits[$kind]) { $tooLarge += "$one $kind" }
    }
}
if ($tooLarge) { throw "too large: $($tooLarge -join ', ')" }
