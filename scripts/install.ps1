# Schrimp (.smp) Windows PowerShell installer with SHA-256 verification
$ErrorActionPreference = "Stop"
$Repo = "bchenner/schrimp"
$Target = "x86_64-pc-windows-msvc"
$Archive = "schrimp-$Target.zip"
$BaseUrl = "https://github.com/$Repo/releases/latest/download"
$InstallDir = if ($env:SCHRIMP_INSTALL_DIR) { $env:SCHRIMP_INSTALL_DIR } else { Join-Path $env:USERPROFILE ".schrimp\bin" }
$Tmp = Join-Path $env:TEMP ("schrimp-install-" + [guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Force -Path $Tmp | Out-Null
# The progress bar of Windows PowerShell 5.1 makes a download of 0.5 seconds take 15 to 20.
$OldProgress = $ProgressPreference
$ProgressPreference = "SilentlyContinue"
try {
    Invoke-WebRequest -UseBasicParsing -Uri "$BaseUrl/$Archive" -OutFile (Join-Path $Tmp $Archive)
    Invoke-WebRequest -UseBasicParsing -Uri "$BaseUrl/SHA256SUMS.txt" -OutFile (Join-Path $Tmp "SHA256SUMS.txt")
    $expected = (Select-String -Path (Join-Path $Tmp "SHA256SUMS.txt") -Pattern $Archive).Line.Split()[0].ToLower()
    $actual = (Get-FileHash (Join-Path $Tmp $Archive) -Algorithm SHA256).Hash.ToLower()
    if ($expected -ne $actual) { throw "SHA-256 mismatch: expected $expected, got $actual" }
    New-Item -ItemType Directory -Force -Path $InstallDir | Out-Null
    Expand-Archive -Path (Join-Path $Tmp $Archive) -DestinationPath $InstallDir -Force
    Write-Host "Installed schrimp.exe, smp.exe, schrimp-gpu.exe into $InstallDir (verified SHA-256: $actual)"
} finally {
    $ProgressPreference = $OldProgress
    Remove-Item -Recurse -Force $Tmp -ErrorAction SilentlyContinue
}
