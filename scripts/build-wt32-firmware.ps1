[CmdletBinding()]
param(
    [string]$OutputDirectory
)

$ErrorActionPreference = "Stop"

$repoRoot = Split-Path -Parent $PSScriptRoot
$sourceSketch = Join-Path $repoRoot "esp8266.ino"

if (-not (Test-Path -LiteralPath $sourceSketch -PathType Leaf)) {
    throw "Could not find esp8266.ino at: $sourceSketch"
}

if (-not (Get-Command arduino-cli -ErrorAction SilentlyContinue)) {
    throw "arduino-cli is not installed or is not on PATH. Install Arduino CLI, reopen PowerShell, and run this script again."
}

$vendoId = Read-Host "Enter the 64-character Vendo ID from Admin > Vendos"
if ($vendoId -notmatch '^[0-9a-fA-F]{64}$') {
    throw "The Vendo ID must be exactly 64 hexadecimal characters."
}

$secureCredential = Read-Host "Enter the 64-character credential shown when the Vendo was created or its credential was rotated" -AsSecureString
$credentialBstr = [IntPtr]::Zero
$credentialPlain = $null
$tempRoot = Join-Path ([System.IO.Path]::GetTempPath()) ("LibreFi-WT32-" + [Guid]::NewGuid().ToString("N"))
$sketchDirectory = Join-Path $tempRoot "LibreFiVendo"
$buildPath = Join-Path $tempRoot "build"
$buildOutput = if ([string]::IsNullOrWhiteSpace($OutputDirectory)) {
    Join-Path $repoRoot "firmware-build\wt32-eth01"
} else {
    [System.IO.Path]::GetFullPath($OutputDirectory)
}

try {
    $credentialBstr = [Runtime.InteropServices.Marshal]::SecureStringToBSTR($secureCredential)
    $credentialPlain = [Runtime.InteropServices.Marshal]::PtrToStringBSTR($credentialBstr)

    if ($credentialPlain -notmatch '^[0-9a-fA-F]{64}$') {
        throw "The Vendo credential must be exactly 64 hexadecimal characters. Do not paste it into chat or a GitHub secret."
    }

    $sketch = [System.IO.File]::ReadAllText($sourceSketch)
    $idPlaceholder = 'const char *VENDO_ID = "PASTE_VENDO_ID_HERE";'
    $credentialPlaceholder = 'const char *VENDO_CREDENTIAL = "PASTE_ONE_TIME_VENDO_CREDENTIAL_HERE";'

    if (($sketch.Split([string[]]@($idPlaceholder), [StringSplitOptions]::None).Length - 1) -ne 1) {
        throw "Expected exactly one VENDO_ID placeholder in esp8266.ino; refusing to build."
    }
    if (($sketch.Split([string[]]@($credentialPlaceholder), [StringSplitOptions]::None).Length - 1) -ne 1) {
        throw "Expected exactly one VENDO_CREDENTIAL placeholder in esp8266.ino; refusing to build."
    }

    $sketch = $sketch.Replace($idPlaceholder, ('const char *VENDO_ID = "' + $vendoId.ToLowerInvariant() + '";'))
    $sketch = $sketch.Replace($credentialPlaceholder, ('const char *VENDO_CREDENTIAL = "' + $credentialPlain.ToLowerInvariant() + '";'))

    New-Item -ItemType Directory -Path $sketchDirectory -Force | Out-Null
    New-Item -ItemType Directory -Path $buildOutput -Force | Out-Null
    [System.IO.File]::WriteAllText(
        (Join-Path $sketchDirectory "LibreFiVendo.ino"),
        $sketch,
        [System.Text.UTF8Encoding]::new($false)
    )

    Write-Host "Updating Arduino package index..."
    & arduino-cli core update-index
    if ($LASTEXITCODE -ne 0) { throw "Arduino CLI core update-index failed." }

    Write-Host "Ensuring the ESP32 platform is installed..."
    & arduino-cli core install esp32:esp32
    if ($LASTEXITCODE -ne 0) { throw "Installing esp32:esp32 failed." }

    Write-Host "Ensuring required Arduino libraries are installed..."
    & arduino-cli lib install ArduinoJson WebSockets
    if ($LASTEXITCODE -ne 0) { throw "Installing ArduinoJson/WebSockets failed." }

    Write-Host "Compiling WT32-ETH01 firmware. Credentials are not printed."
    & arduino-cli compile --warnings all --fqbn esp32:esp32:wt32-eth01 --output-dir $buildOutput --build-path $buildPath $sketchDirectory
    if ($LASTEXITCODE -ne 0) { throw "WT32-ETH01 firmware compilation failed." }

    $firmwareBin = Join-Path $buildOutput "LibreFiVendo.ino.bin"
    if (-not (Test-Path -LiteralPath $firmwareBin -PathType Leaf)) {
        throw "Compilation returned success but the expected firmware file was not found: $firmwareBin"
    }

    Write-Host ""
    Write-Host "WT32-ETH01 firmware build completed."
    Write-Host "Firmware: $firmwareBin"
    Write-Host "This script does not flash the board."
    Write-Host "Keep this firmware file private: it contains the Vendo credential."
}
finally {
    if ($credentialBstr -ne [IntPtr]::Zero) {
        [Runtime.InteropServices.Marshal]::ZeroFreeBSTR($credentialBstr)
    }
    $credentialPlain = $null
    $secureCredential = $null
    if (Test-Path -LiteralPath $tempRoot) {
        Remove-Item -LiteralPath $tempRoot -Recurse -Force -ErrorAction SilentlyContinue
    }
}
