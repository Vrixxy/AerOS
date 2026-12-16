# Runs Aero's engine on AerOS in a VM that looks like the laptop: one NVMe
# disk with the AerOS partition and the data partition holding the model
# (build\aero-disk.img, made by tools\make-aero-disk.sh). The test kernel
# (feature aero-probe) has no account: it opens the desktop, types into Aero's
# box and puts the answers on the serial line. Screenshots in build\aero-shots.
param([int]$Seconds = 400, [int]$Memory = 7680, [int]$Processors = 8, [switch]$NoBuild)

$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
$disk = Join-Path $root "build\aero-disk.img"
$log = Join-Path $root "build\aero-live.log"
$variables = Join-Path $root "build\edk2-vars-aero.fd"
$qemu = Join-Path $env:ProgramFiles "qemu\qemu-system-x86_64.exe"
$share = Join-Path $env:ProgramFiles "qemu\share"
$target = Join-Path $root "target\aero-probe"
if (-not $NoBuild) {
    Push-Location (Join-Path $root "kernel")
    try {
        # The link map turns addresses seen while it runs into names.
        $env:CARGO_PROFILE_RELEASE_STRIP = "none"
        cargo rustc --release --target x86_64-unknown-uefi --target-dir $target --features aero-probe -- "-Clink-arg=/MAP:$root\build\aero.map"
        if ($LASTEXITCODE -ne 0) { throw "the kernel did not build" }
    } finally { Pop-Location }
    $kernel = Join-Path $target "x86_64-unknown-uefi\release\aeros-kernel.efi"
    python (Join-Path $PSScriptRoot "put-boot-file.py") $disk $kernel
    if ($LASTEXITCODE -ne 0) { throw "the kernel was not copied to the disk image" }
}
Copy-Item -Force -LiteralPath (Join-Path $share "edk2-i386-vars.fd") -Destination $variables
if (Test-Path -LiteralPath $log) { Remove-Item -Force -LiteralPath $log }
$arguments = @(
    "-machine", "q35,accel=whpx", "-m", "${Memory}M", "-smp", "$Processors",
    "-cpu", "qemu64,+nx,+smep,+smap,+xsave,+xsaveopt,+rdrand,+rdtscp,+pdpe1gb,+sha-ni,+ssse3,+sse4.1,+sse4.2,+popcnt,+avx,+avx2,+fma,+f16c,+bmi1,+bmi2,+movbe",
    "-drive", "if=pflash,format=raw,unit=0,readonly=on,file=`"$share\edk2-x86_64-code.fd`"",
    "-drive", "if=pflash,format=raw,unit=1,file=$variables",
    "-drive", "id=d0,if=none,format=raw,file=$disk",
    "-device", "nvme,drive=d0,serial=AERO1",
    "-device", "virtio-vga", "-display", "none",
    # What AerOS plays (Aero's voice among it) goes to a file.
    "-audiodev", "wav,id=snd0,path=$root\build\aero-live.wav,out.frequency=48000",
    "-device", "intel-hda", "-device", "hda-output,audiodev=snd0",
    "-serial", "file:$log", "-monitor", "tcp:127.0.0.1:45512,server,nowait", "-no-reboot"
)
$process = Start-Process -FilePath $qemu -ArgumentList $arguments -PassThru -WindowStyle Hidden -RedirectStandardError (Join-Path $root "build\aero-live.err")
Write-Host "QEMU pid $($process.Id)"
$until = (Get-Date).AddSeconds($Seconds)
$asked = 0
while ((Get-Date) -lt $until -and -not $process.HasExited) {
    Start-Sleep -Seconds 2
    # A picture of each permission prompt while it is up.
    $seen = if (Test-Path -LiteralPath $log) { @(Select-String -LiteralPath $log -Pattern "AEROS_PERMISSION_ASKED").Count } else { 0 }
    if ($seen -gt $asked) {
        $asked = $seen
        try {
            $client = New-Object System.Net.Sockets.TcpClient("127.0.0.1", 45512)
            $writer = New-Object System.IO.StreamWriter($client.GetStream())
            $picture = (Join-Path $root "build\permission-ui\permission-$asked.ppm").Replace("\", "/")
            $writer.WriteLine("screendump $picture")
            $writer.Flush()
            Start-Sleep -Seconds 1
            $client.Close()
        } catch { }
    }
    if ((Test-Path -LiteralPath $log) -and (Select-String -LiteralPath $log -Pattern "AEROS_AERO_PROBE done|AEROS_PANIC|KERNEL PANIC|X64 Exception" -Quiet)) { break }
}
if (-not $process.HasExited) {
    # Quitting through the monitor lets QEMU finish the sound file's header.
    try {
        $client = New-Object System.Net.Sockets.TcpClient("127.0.0.1", 45512)
        $writer = New-Object System.IO.StreamWriter($client.GetStream())
        $writer.WriteLine("quit")
        $writer.Flush()
        $null = $process.WaitForExit(10000)
        $client.Close()
    } catch { }
}
if (-not $process.HasExited) { Stop-Process -Id $process.Id -Force }
Select-String -LiteralPath $log -Pattern "AEROS_AERO|AEROS_DATAPART |PANIC|EXCEPTION|OUT_OF_MEMORY" | ForEach-Object { $_.Line }
