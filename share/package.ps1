# Builds the files to publish: share\JetTab.zip and share\JetTab.zip.sha256
# Usage: powershell -ExecutionPolicy Bypass -File share\package.ps1
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot
$cargo = "$env:USERPROFILE\.cargo\bin\cargo.exe"

# Rust stores the paths of your PC in the program, with your user name. Replace them with "~".
$before = $env:CARGO_ENCODED_RUSTFLAGS
$env:CARGO_ENCODED_RUSTFLAGS = "--remap-path-prefix=$env:USERPROFILE=~"
try {
    & $cargo build --release --manifest-path "$root\Cargo.toml" --target-dir "$root\target\share"
    if ($LASTEXITCODE -ne 0) { throw 'The build failed. Nothing was packaged.' }
} finally { $env:CARGO_ENCODED_RUSTFLAGS = $before }

$exe = "$root\target\share\release\JetTab.exe"
$bytes = [IO.File]::ReadAllBytes($exe)
foreach ($encoding in [Text.Encoding]::GetEncoding(28591), [Text.Encoding]::Unicode) {
    if ($encoding.GetString($bytes).IndexOf($env:USERNAME, [StringComparison]::OrdinalIgnoreCase) -ge 0) {
        throw "The program contains your user name ($env:USERNAME). Nothing was packaged."
    }
}

$zip = "$PSScriptRoot\JetTab.zip"
Compress-Archive -Path $exe, "$PSScriptRoot\README.txt" -DestinationPath $zip -Force
$hash = (Get-FileHash $zip -Algorithm SHA256).Hash.ToLower()
[IO.File]::WriteAllText("$zip.sha256", "$hash  JetTab.zip`n")
Write-Host "Ready: $zip"
Write-Host "SHA-256: $hash"
