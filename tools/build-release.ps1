param(
    [Parameter(Mandatory)][string]$Version,
    # The release number, as built into the kernel (AEROS_RELEASE): YYYYMMDDNN.
    [Parameter(Mandatory)][string]$Release,
    [Parameter(Mandatory)][string]$Kernel,
    # A Linux image that starts with the read-only ext4 root (the rest is ignored).
    [Parameter(Mandatory)][string]$RootImage,
    # The public half is installer\aeros.der; the private half stays in the TPM.
    [string]$Thumbprint = "6C18A60077ABC0A9C690C6264ED01D6D074A6D72",
    # shimx64.efi and mmx64.efi (Microsoft-signed) and the start menu's grubx64.efi.
    [string]$BootFiles = "build\release\boot",
    [int]$DataMiB = 2400,
    # Only builds the files Setup downloads, or only Setup itself.
    [switch]$SkipSetup
)

# Makes build\release\v<Version>: what goes into a GitHub release. AerOS Setup
# (AerOS-Setup.exe) is small and downloads AerOS-System.zip; AerOS-Release.txt
# says which file that is (size, SHA-256) and carries AerOS's signature (.sig),
# which Setup checks before it uses anything (installer\Release.cs).
$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
if ($Version -notmatch '^\d{1,4}(\.\d{1,4}){1,2}$') { throw "Version must look like 0.2.0" }
if ($Release -notmatch '^\d{10}$') { throw "Release must be YYYYMMDDNN" }
function Resolve-Local([string]$path) { if ([IO.Path]::IsPathRooted($path)) { $path } else { Join-Path $root $path } }
$out = Join-Path $root "build\release\v$Version"
$work = Join-Path $root "build\release\work"
New-Item -ItemType Directory -Force $out, $work | Out-Null
$boot = Resolve-Local $BootFiles

$signtool = Get-ChildItem "${env:ProgramFiles(x86)}\Windows Kits\10\bin\*\x64\signtool.exe" | Sort-Object FullName | Select-Object -Last 1 -ExpandProperty FullName
$signedKernel = Join-Path $work "BOOTX64.EFI"
Copy-Item -Force -LiteralPath (Resolve-Local $Kernel) $signedKernel
& $signtool sign /q /fd SHA256 /sha1 $Thumbprint /s My $signedKernel
if ($LASTEXITCODE -ne 0) { throw "signing the kernel failed" }
foreach ($name in "shimx64.efi", "mmx64.efi", "grubx64.efi") {
    $signature = Get-AuthenticodeSignature -LiteralPath (Join-Path $boot $name)
    if ($null -eq $signature.SignerCertificate -or $signature.Status -eq "HashMismatch") { throw "$name isn't signed" }
    if ($name -eq "grubx64.efi" -and $signature.SignerCertificate.Thumbprint -ne $Thumbprint) { throw "$name isn't signed with AerOS's key" }
}

# The Linux root's length, from its superblock.
$image = Resolve-Local $RootImage
$superblock = New-Object byte[] 1024
$stream = [IO.File]::OpenRead($image)
try { [void]$stream.Seek(1024, 'Begin'); [void]$stream.Read($superblock, 0, 1024) } finally { $stream.Dispose() }
if ([BitConverter]::ToUInt16($superblock, 0x38) -ne 0xEF53) { throw "$RootImage doesn't start with an ext4 root" }
$rootBytes = [int64][BitConverter]::ToUInt32($superblock, 4) * (1024 -shl [BitConverter]::ToUInt32($superblock, 0x18))
if ($rootBytes + [int64]$DataMiB * 1MB -ge 4GB) { throw "ROOTFS would not fit FAT32's 4 GiB file limit" }
$data = Join-Path $work "data-area.img"
$wslData = "/mnt/" + $data.Substring(0, 1).ToLower() + ($data.Substring(2) -replace '\\', '/')
& wsl -d Debian -u root -- sh -c "rm -f '$wslData' && truncate -s ${DataMiB}M '$wslData' && mkfs.ext4 -q -F -m 0 -O ^has_journal -E lazy_itable_init=1 -L aeros-data '$wslData'"
if ($LASTEXITCODE -ne 0) { throw "mkfs.ext4 for the data area failed" }

# Wi-Fi and Bluetooth firmware (redistributable, linux-firmware), as tested.
$firmware = Join-Path $root "build\firmware\mediatek"
$firmwareFiles = [ordered]@{
    "MT7961P.BIN" = "WIFI_MT7961_patch_mcu_1_2_hdr.bin", "a276c06c2b772adb50b86639d33c82824ff4c21d617feb78caea74c040b873f6"
    "MT7961R.BIN" = "WIFI_RAM_CODE_MT7961_1.bin", "b94217a951518a9c14095765f367bc5dd7698f2dc033941d6f18fc2ebd6a2ab9"
    "MT7961B.BIN" = "BT_RAM_CODE_MT7961_1_2_hdr.bin", "7a440a0f7404c73a2f03d8cc0475ac9f7fdc931b494dce37705e7d578153dbae"
}
$pack = Join-Path $work "FIRMWARE.PAK"
python (Join-Path $PSScriptRoot "firmware-pak.py") (Join-Path $root "build\gpu\firmware") $pack "amdgpu/green_sardine_*.bin" | Out-Host
if ($LASTEXITCODE -ne 0) { throw "firmware-pak.py failed" }

Add-Type -AssemblyName System.IO.Compression, System.IO.Compression.FileSystem
$zipPath = Join-Path $out "AerOS-System.zip"
Remove-Item -Force -ErrorAction SilentlyContinue -LiteralPath $zipPath
$archive = [IO.Compression.ZipFile]::Open($zipPath, 'Create')
$script:unpacked = [int64]0
# One entry made of the given (file, length) parts; -1 takes the whole file.
function Add-Entry([string]$Name, [object[]]$Parts) {
    $output = $archive.CreateEntry($Name, [IO.Compression.CompressionLevel]::Optimal).Open()
    try {
        foreach ($part in $Parts) {
            $source = [IO.File]::OpenRead($part[0])
            try {
                $left = if ($part[1] -ge 0) { [int64]$part[1] } else { $source.Length }
                $script:unpacked += $left
                $buffer = New-Object byte[] (1MB)
                while ($left -gt 0) {
                    $read = $source.Read($buffer, 0, [int][Math]::Min([int64]$buffer.Length, $left))
                    if ($read -le 0) { throw "$($part[0]) ended early" }
                    $output.Write($buffer, 0, $read)
                    $left -= $read
                }
            } finally { $source.Dispose() }
        }
    } finally { $output.Dispose() }
}
function Add-Text([string]$Name, [string]$Text) {
    $path = Join-Path $work "text.tmp"
    [IO.File]::WriteAllText($path, $Text, [Text.Encoding]::ASCII)
    Add-Entry $Name @(, @($path, -1))
}
try {
    Add-Entry "EFI/BOOT/BOOTX64.EFI" @(, @($signedKernel, -1))
    foreach ($name in "shimx64.efi", "mmx64.efi", "grubx64.efi") { Add-Entry "EFI/BOOT/$name" @(, @((Join-Path $boot $name), -1)) }
    Add-Entry "EFI/ubuntu/grub.cfg" @(, @((Join-Path $root "assets\bootmenu\grub.cfg"), -1))
    $theme = Resolve-Local "build\grubmenu\theme"
    foreach ($file in Get-ChildItem -Recurse -File $theme) {
        Add-Entry ("EFI/ubuntu/menu/" + $file.FullName.Substring($theme.Length + 1).Replace('\', '/')) @(, @($file.FullName, -1))
    }
    foreach ($name in $firmwareFiles.Keys) {
        $source, $hash = $firmwareFiles[$name]
        $path = Join-Path $firmware $source
        if ((Get-FileHash -Algorithm SHA256 -LiteralPath $path).Hash -ne $hash) { throw "$source isn't the firmware AerOS was tested with" }
        Add-Entry $name @(, @($path, -1))
    }
    Add-Entry "FIRMWARE.PAK" @(, @($pack, -1))
    Add-Text "AMDGPU.ON" "amdgpu may drive the Radeon; delete this file to turn it off`r`n"
    Add-Text "AMDGPU.DC" "1"
    Add-Entry "VMLINUZ" @(, @((Join-Path $root "build\esp\VMLINUZ"), -1))
    Add-Entry "INITRD" @(, @((Join-Path $root "build\esp\INITRD"), -1))
    Add-Entry "ROOTFS" @(@($image, $rootBytes), @($data, -1))
    Add-Entry "AEROS.DER" @(, @((Join-Path $root "installer\aeros.der"), -1))
    foreach ($file in Get-ChildItem -File (Join-Path $root "build\release\licenses")) { Add-Entry "LICENSES/$($file.Name)" @(, @($file.FullName, -1)) }
    Add-Entry "LICENSES/THIRD_PARTY_NOTICES.md" @(, @((Join-Path $root "THIRD_PARTY_NOTICES.md"), -1))
    # Marks an installed system: AerOS then leaves the partition's root alone.
    Add-Text "INSTALL.TXT" "AerOS, installed by AerOS Setup.`r`n"
} finally { $archive.Dispose() }

$size = (Get-Item -LiteralPath $zipPath).Length
if ($size -ge 2GB) { throw "GitHub takes files up to 2 GB; AerOS-System.zip is $size bytes" }
$list = "AerOS release`nsetup=1`nrelease=$Release`nversion=$Version`nfile=AerOS-System.zip`nsize=$size`nsha256=$((Get-FileHash -Algorithm SHA256 -LiteralPath $zipPath).Hash.ToLower())`nunpacked=$($script:unpacked)`n"
$bytes = [Text.Encoding]::ASCII.GetBytes($list)
$certificate = Get-Item "Cert:\CurrentUser\My\$Thumbprint"
$key = [Security.Cryptography.X509Certificates.RSACertificateExtensions]::GetRSAPrivateKey($certificate)
$signature = $key.SignData($bytes, [Security.Cryptography.HashAlgorithmName]::SHA256, [Security.Cryptography.RSASignaturePadding]::Pkcs1)
[IO.File]::WriteAllBytes((Join-Path $out "AerOS-Release.txt"), $bytes)
[IO.File]::WriteAllBytes((Join-Path $out "AerOS-Release.txt.sig"), $signature)

if (-not $SkipSetup) {
    & dotnet build (Join-Path $root "installer\AerOSSetup.csproj") -c Release -nologo -v q
    if ($LASTEXITCODE -ne 0) { throw "AerOS Setup didn't build" }
    Copy-Item -Force (Join-Path $root "build\installer\bin\Release\net48\AerOS-Setup.exe") $out
}
Remove-Item -Recurse -Force -LiteralPath $work
Get-ChildItem $out | ForEach-Object { "{0,-26} {1,10:N1} MB" -f $_.Name, ($_.Length / 1MB) }
