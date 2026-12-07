param(
    [int]$CpuCount = 2,
    [int]$MemoryMiB = 1024,
    [string]$Accel = "whpx:tcg",
    [int]$TimeoutSeconds = 240
)
# Boots the normal (not boot-test) kernel in QEMU until the desktop is ready
# and prints the boot stages, so a change to what runs at every start can be
# checked and timed. Uses a copy of build\esp-test (left by tools\test.ps1),
# which holds no account: the boot ends at setup, no saved data is touched.

$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
$source = Join-Path $root "build\esp-test"
$esp = Join-Path $root "build\esp-normal"
$serial = Join-Path $root "build\normal-boot.log"
$binary = Join-Path $root "target\x86_64-unknown-uefi\release\aeros-kernel.efi"
if (-not (Test-Path -LiteralPath $source)) {
    throw "build\esp-test is missing: run tools\test.ps1 once first"
}

Push-Location (Join-Path $root "kernel")
try {
    # $env:AEROS_EXTRA_FEATURES = "serial-stamps" times every line.
    if ($env:AEROS_EXTRA_FEATURES) {
        cargo build --release --target x86_64-unknown-uefi --features $env:AEROS_EXTRA_FEATURES
    } else {
        cargo build --release --target x86_64-unknown-uefi
    }
    if ($LASTEXITCODE -ne 0) { throw "the kernel did not build" }
} finally {
    Pop-Location
}

if (Test-Path -LiteralPath $esp) { Remove-Item -Recurse -Force -LiteralPath $esp }
Copy-Item -Recurse -Force -LiteralPath $source -Destination $esp
Copy-Item -Force -LiteralPath $binary -Destination (Join-Path $esp "EFI\BOOT\BOOTX64.EFI")

$qemu = Join-Path $env:ProgramFiles "qemu\qemu-system-x86_64.exe"
$firmware = Join-Path $env:ProgramFiles "qemu\share\edk2-x86_64-code.fd"
$variables = Join-Path $root "build\edk2-normal-vars.fd"
Copy-Item -Force -LiteralPath (Join-Path $env:ProgramFiles "qemu\share\edk2-i386-vars.fd") -Destination $variables
Remove-Item -Force -ErrorAction SilentlyContinue -LiteralPath $serial
$arguments = @(
    "-machine", "q35,accel=$Accel",
    "-m", "${MemoryMiB}M",
    "-smp", "$CpuCount",
    "-cpu", "qemu64,+nx,+smep,+smap,+xsave,+xsaveopt,+rdrand,+rdtscp,+pdpe1gb",
    "-drive", "if=pflash,format=raw,unit=0,readonly=on,file=$firmware",
    "-drive", "if=pflash,format=raw,unit=1,file=$variables",
    "-drive", "format=raw,file=fat:rw:$esp",
    "-device", "virtio-vga",
    "-device", "qemu-xhci,id=xhci",
    "-device", "usb-kbd,bus=xhci.0",
    "-device", "usb-tablet,bus=xhci.0",
    "-nic", "user,model=e1000e",
    "-display", "none",
    "-serial", "file:$serial",
    "-no-reboot"
)
$start = [System.Diagnostics.ProcessStartInfo]::new()
$start.FileName = $qemu
$start.Arguments = ($arguments | ForEach-Object { if ($_ -match '\s') { '"' + $_ + '"' } else { $_ } }) -join " "
$start.UseShellExecute = $false
$start.CreateNoWindow = $true
$process = [System.Diagnostics.Process]::Start($start)
$deadline = (Get-Date).AddSeconds($TimeoutSeconds)
$output = ""
try {
    while ((Get-Date) -lt $deadline -and -not $process.HasExited) {
        Start-Sleep -Seconds 2
        if (Test-Path -LiteralPath $serial) {
            $output = Get-Content -Raw -LiteralPath $serial -ErrorAction SilentlyContinue
            if ($output -match "AEROS_STAGE ready|panicked|INVARIANT_FAILURE") { break }
        }
    }
} finally {
    if (-not $process.HasExited) { Stop-Process -Id $process.Id -Force }
}
$output -split "`n" | Where-Object { $_ -match "AEROS_STAGE|panicked|INVARIANT_FAILURE" } | ForEach-Object { $_.Trim() }
if ($output -notmatch "AEROS_STAGE ready ms=(\d+)") {
    throw "the normal boot did not reach the desktop (see build\normal-boot.log)"
}
"normal boot ready after $($Matches[1]) ms"
