# JetTab installer. Run it in PowerShell:
#   irm https://raw.githubusercontent.com/JRCXZZZZ/jettab/main/install.ps1 | iex
#
# It downloads JetTab, checks the download, installs it for your user only (no
# administrator needed), adds it to the Start menu and opens it.
# To remove it: Settings > Apps > JetTab > Uninstall.

& {
    $ErrorActionPreference = 'Stop'
    $ProgressPreference = 'SilentlyContinue'   # the progress bar makes downloads very slow
    $repo = 'JRCXZZZZ/jettab'

    $uninstaller = @'
# Removes JetTab. Your zones and settings are kept.
$ErrorActionPreference = 'SilentlyContinue'
$folder = $PSScriptRoot
$exe = Join-Path $folder 'JetTab.exe'

if (Test-Path $exe) { Start-Process $exe '--exit' -Wait }
Start-Sleep -Milliseconds 800
Get-Process JetTab | Where-Object { $_.Path -eq $exe } | Stop-Process -Force
Start-Sleep -Milliseconds 300

$run = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run'
if ((Get-ItemProperty $run).JetTab -like "*$exe*") { Remove-ItemProperty $run -Name JetTab }
Remove-Item (Join-Path ([Environment]::GetFolderPath('Programs')) 'JetTab.lnk')
Remove-Item 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\JetTab'
foreach ($name in 'JetTab.exe', 'README.txt', 'uninstall.ps1') { Remove-Item (Join-Path $folder $name) -Force }
Set-Location $env:TEMP
if (-not (Get-ChildItem $folder -Force)) { Remove-Item $folder }

if (Test-Path $exe) {
    Write-Host 'JetTab.exe is still in use. Close JetTab and delete it from:' $folder -ForegroundColor Yellow
} else {
    Write-Host 'JetTab was removed.' -ForegroundColor Green
    Write-Host "Your zones are kept in $env:USERPROFILE\.jettab (delete it if you want)."
}
Start-Sleep -Seconds 3
'@

    $temp = Join-Path $env:TEMP ('jettab-' + [guid]::NewGuid())
    try {
        if ([Environment]::OSVersion.Version.Major -lt 10 -or -not [Environment]::Is64BitOperatingSystem) {
            throw 'JetTab needs 64-bit Windows 10 or 11.'
        }
        $source = $env:JETTAB_URL   # only used for testing
        if (-not $source) {
            $source = "https://github.com/$repo/releases/latest/download"
        }

        Write-Host 'Downloading JetTab...'
        [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12
        New-Item -ItemType Directory $temp | Out-Null
        $zip = Join-Path $temp 'JetTab.zip'
        Invoke-WebRequest "$source/JetTab.zip" -OutFile $zip -UseBasicParsing
        Invoke-WebRequest "$source/JetTab.zip.sha256" -OutFile "$zip.sha256" -UseBasicParsing
        $expected = ((Get-Content "$zip.sha256" -Raw).Trim() -split '\s+')[0]
        if ((Get-FileHash $zip -Algorithm SHA256).Hash -ne $expected) {
            throw 'The download is damaged. Please try again.'
        }
        Expand-Archive $zip (Join-Path $temp 'files')
        $new = Join-Path $temp 'files\JetTab.exe'
        if (-not (Test-Path $new)) { throw 'The download is incomplete. Please try again.' }

        Write-Host 'Installing...'
        $folder = Join-Path $env:LOCALAPPDATA 'Programs\JetTab'
        $exe = Join-Path $folder 'JetTab.exe'
        # Close any open copy first: Windows cannot replace a running program.
        Start-Process $new '--exit' -Wait
        $wait = 0
        while ((Get-Process JetTab -ErrorAction SilentlyContinue) -and $wait -lt 30) { Start-Sleep -Milliseconds 100; $wait++ }
        if (Get-Process JetTab -ErrorAction SilentlyContinue) { throw 'JetTab is open and did not close. Close it and try again.' }

        New-Item -ItemType Directory $folder -Force | Out-Null
        Copy-Item (Join-Path $temp 'files\*') $folder -Force
        Set-Content (Join-Path $folder 'uninstall.ps1') $uninstaller -Encoding UTF8

        $link = (New-Object -ComObject WScript.Shell).CreateShortcut((Join-Path ([Environment]::GetFolderPath('Programs')) 'JetTab.lnk'))
        $link.TargetPath = $exe
        $link.WorkingDirectory = $folder
        $link.Description = 'Draw boxes on your screen. Your windows go in the boxes.'
        $link.Save()

        # This makes it show up in Settings > Apps.
        $key = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\JetTab'
        New-Item $key -Force | Out-Null
        $values = @{
            DisplayName     = 'JetTab'
            DisplayIcon     = $exe
            InstallLocation = $folder
            UninstallString = "powershell.exe -NoProfile -ExecutionPolicy Bypass -File `"$folder\uninstall.ps1`""
        }
        foreach ($name in $values.Keys) { Set-ItemProperty $key $name $values[$name] }
        foreach ($name in 'NoModify', 'NoRepair') { Set-ItemProperty $key $name 1 -Type DWord }

        Start-Process $exe
        Write-Host ''
        Write-Host 'JetTab is ready!' -ForegroundColor Green
        Write-Host 'Press Alt + Q to draw your boxes. Look for the little face next to the clock.'
    } catch {
        Write-Host "JetTab was not installed: $($_.Exception.Message)" -ForegroundColor Red
    } finally {
        Remove-Item $temp -Recurse -Force -ErrorAction SilentlyContinue
    }
}
