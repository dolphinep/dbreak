# Checks the Windows installer on a CI runner (release.yml): install, what a
# user sees, the command line, MCP, install over it, uninstall. It writes to
# the current user's profile: for a throwaway machine only.
param([Parameter(Mandatory)][string]$Setup, [Parameter(Mandatory)][string]$Version)
$ErrorActionPreference = 'Stop'
$env:DBREAK_NO_KEYCHAIN = '1'

function Check($ok, $what) { if (-not $ok) { throw "FAILED: $what" }; Write-Host "ok  $what" }
function Run-Setup($file, $more) {
  $p = Start-Process $file -ArgumentList (@('/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART') + $more) -PassThru
  if (-not $p.WaitForExit(120000)) { $p.Kill(); throw "$file did not finish" }
  Check ($p.ExitCode -eq 0) "$(Split-Path $file -Leaf) exit code $($p.ExitCode)"
}

$dir = "$env:LOCALAPPDATA\Programs\DBreak"
$exe = "$dir\dbreak.exe"
$menu = "$([Environment]::GetFolderPath('Programs'))\DBreak.lnk"
$desk = "$([Environment]::GetFolderPath('Desktop'))\DBreak.lnk"
$reg = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\*'
function Entry { @(Get-ItemProperty $reg -ErrorAction SilentlyContinue | Where-Object DisplayName -eq 'DBreak') }

Run-Setup $Setup @('/TASKS=desktopicon')
Check (Test-Path $exe) "installed for this user in $dir"
Check (Test-Path $menu) 'Start menu shortcut'
Check (Test-Path $desk) 'desktop shortcut'
$e = Entry
Check ($e.Count -eq 1 -and $e[0].DisplayVersion -eq $Version) "Settings > Apps shows DBreak $Version"

# The icon and the version details are one resource.
$info = (Get-Item $exe).VersionInfo
Check ($info.ProductName -eq 'DBreak' -and $info.ProductVersion -like "$Version*") 'icon and version details'
$b = [IO.File]::ReadAllBytes($exe)
$pe = [BitConverter]::ToInt32($b, 0x3c)
Check ([BitConverter]::ToUInt16($b, $pe + 24 + 68) -eq 2) 'a window app: no console window'
$text = [Text.Encoding]::ASCII.GetString($b)
foreach ($dll in 'VCRUNTIME140', 'MSVCP140') {
  Check ($text.IndexOf("$dll.dll", [StringComparison]::OrdinalIgnoreCase) -lt 0) "does not need $dll.dll"
}

# The command line still answers when something reads it.
$help = (& $exe --help | Out-String)
Check ($help -match 'usage: dbreak') '--help into a pipe'
$hello = '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"smoke","version":"1"}}}'
$tmp = New-Item -ItemType Directory (Join-Path $env:RUNNER_TEMP 'smoke') -Force
[IO.File]::WriteAllText("$tmp\in.txt", "$hello`n")
foreach ($how in 'direct', 'cmd') {
  $line = if ($how -eq 'cmd') { @('cmd.exe', "/d /c `"`"$exe`" --mcp`"") } else { @($exe, '--mcp') }
  $p = Start-Process $line[0] -ArgumentList $line[1] -NoNewWindow -PassThru `
    -RedirectStandardInput "$tmp\in.txt" -RedirectStandardOutput "$tmp\$how.out" -RedirectStandardError "$tmp\$how.err"
  if (-not $p.WaitForExit(30000)) { $p.Kill($true) }
  $out = Get-Content "$tmp\$how.out" -Raw
  if ($out -notmatch 'serverInfo') { Get-Content "$tmp\$how.err" | Select-Object -Last 20 | Write-Host }
  Check ($out -match 'serverInfo') "MCP on stdio ($how)"
}

# Started like from the Start menu. A runner has no graphics driver, so the
# window may be the message about it; either way no console comes with it.
$p = Start-Process $exe -PassThru
Start-Sleep 8
$p.Refresh()
$con = @(Get-CimInstance Win32_Process -Filter "Name='conhost.exe' OR Name='OpenConsole.exe'" | Where-Object ParentProcessId -eq $p.Id)
Write-Host "started: running=$(-not $p.HasExited) window='$(if (-not $p.HasExited) { $p.MainWindowTitle })'"
Check (-not $p.HasExited) 'stays open (the window, or a message why not)'
Check ($con.Count -eq 0) 'no console beside it'
$p.Kill(); $p.WaitForExit()

# Update and uninstall keep the user's files.
$cfg = "$env:USERPROFILE\.config\dbreak"
New-Item -ItemType Directory $cfg -Force | Out-Null
Set-Content "$cfg\smoke-keep.txt" 'keep'
Run-Setup $Setup @()
Check ((Entry).Count -eq 1) 'installing again updates the same app'
Run-Setup "$dir\unins000.exe" @()
for ($i = 0; $i -lt 20 -and (Test-Path $exe); $i++) { Start-Sleep 1 }
Check (-not (Test-Path $exe)) 'uninstalled'
Check (-not (Test-Path $menu) -and -not (Test-Path $desk)) 'shortcuts removed'
Check ((Entry).Count -eq 0) 'gone from Settings > Apps'
Check (Test-Path "$cfg\smoke-keep.txt") 'settings folder kept'
