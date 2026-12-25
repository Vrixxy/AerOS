param([switch]$BootTest, [switch]$LinuxDrivers)

$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
$fontBuilder = Join-Path $PSScriptRoot "build-fonts.ps1"
$userspaceBuilder = Join-Path $PSScriptRoot "build-userspace.ps1"
$esp = Join-Path $root "build\esp"
$boot = Join-Path $esp "EFI\BOOT"
$binary = Join-Path $root "target\x86_64-unknown-uefi\release\aeros-kernel.efi"

# The saved desktop account lives on the ESP (/data). Boot tests must not see
# or delete it, so tests park it in build\account.dat.saved; normal builds
# (run/live) put it back.
$accountLive = Join-Path $esp "account.dat"
$accountSaved = Join-Path $root "build\account.dat.saved"
if ($BootTest) {
    if (Test-Path -LiteralPath $accountLive) {
        Move-Item -Force -LiteralPath $accountLive -Destination $accountSaved
    }
} elseif ((Test-Path -LiteralPath $accountSaved) -and -not (Test-Path -LiteralPath $accountLive)) {
    New-Item -ItemType Directory -Force -Path $esp | Out-Null
    Move-Item -Force -LiteralPath $accountSaved -Destination $accountLive
}

$settingsLive = Join-Path $esp "settings.dat"
$settingsSaved = Join-Path $root "build\settings.dat.saved"
if ($BootTest) {
    if (Test-Path -LiteralPath $settingsLive) {
        Move-Item -Force -LiteralPath $settingsLive -Destination $settingsSaved
    }
} elseif ((Test-Path -LiteralPath $settingsSaved) -and -not (Test-Path -LiteralPath $settingsLive)) {
    Move-Item -Force -LiteralPath $settingsSaved -Destination $settingsLive
}

Push-Location $root
try {
    # Only the ESP path below is this script's output; callers take it as the image.
    & $fontBuilder | Out-Host
    & $userspaceBuilder | Out-Host
    & (Join-Path $PSScriptRoot "build-store-icons.ps1") | Out-Host
    # -LinuxDrivers adds the Linux driver adapter (kernel/linux, needs Zig);
    # it writes what its drivers found to LINUX.LOG on the boot partition.
    $features = @()
    if ($BootTest) { $features += "boot-test" }
    if ($LinuxDrivers) { $features += "linux-drivers" }
    # Extra features for one-off builds, e.g. $env:AEROS_EXTRA_FEATURES = "serial-stamps" to time a boot.
    if ($env:AEROS_EXTRA_FEATURES) { $features += $env:AEROS_EXTRA_FEATURES -split "," }
    # $env:AEROS_PROFILE = "quick" compiles in a few minutes, for tests while working; never install that.
    $profileName = if ($env:AEROS_PROFILE) { $env:AEROS_PROFILE } else { "release" }
    $binary = $binary.Replace("\release\", "\$profileName\")
    if ($features.Count -gt 0) {
        cargo build --profile $profileName --target x86_64-unknown-uefi --features ($features -join ",")
    } else {
        cargo build --profile $profileName --target x86_64-unknown-uefi
    }
    # A failed build must not hand the previous image on as if it were new.
    if ($LASTEXITCODE -ne 0) {
        throw "the kernel did not build (cargo exit code $LASTEXITCODE)"
    }
    New-Item -ItemType Directory -Force -Path $boot | Out-Null
    Copy-Item -Force -LiteralPath $binary -Destination (Join-Path $boot "BOOTX64.EFI")
    # The Radeon in the user's laptop (1002:1638, Cezanne) loads these.
    $firmware = Join-Path $root "build\gpu\firmware"
    $pack = Join-Path $esp "FIRMWARE.PAK"
    if (-not $LinuxDrivers -and (Test-Path -LiteralPath $pack)) {
        # Only the Linux driver build reads it, and boot tests count the files here.
        Remove-Item -Force -LiteralPath $pack
    }
    if ($LinuxDrivers -and (Test-Path -LiteralPath (Join-Path $firmware "amdgpu"))) {
        python (Join-Path $PSScriptRoot "firmware-pak.py") $firmware (Join-Path $esp "FIRMWARE.PAK") "amdgpu/green_sardine_*.bin" | Out-Host
        if ($LASTEXITCODE -ne 0) { throw "firmware-pak.py failed" }
    }
} finally {
    Pop-Location
}

Write-Output $esp
