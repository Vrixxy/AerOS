using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.Linq;
using System.Runtime.InteropServices;
using System.Security.Principal;
using System.Text;
using System.Text.RegularExpressions;
using Microsoft.Win32;

namespace AerOSSetup
{
    /// What the installer found out about this PC.
    sealed class SystemInfo
    {
        public bool Elevated;
        public bool Uefi;
        public bool? SecureBoot;
        public bool? BitLocker;
        public bool Gpt;
        public int DiskNumber = -1;
        public int PartitionNumber = -1;
        public long PartitionOffset;
        public long PartitionSize;
        public long ShrinkMinimum = -1;
        public long FreeBytes;
        public string DiskName = "";
        public string BusType = "";
        public InstallRecord Installed;
        public string Problem;

        /// Largest AerOS partition this PC can give, in bytes: Windows keeps
        /// `Engine.WindowsReserve` free, the shrink can't pass Windows's
        /// unmovable files, and FAT32 caps it at 32 GB.
        public long MaxAerOSBytes
        {
            get
            {
                long byFree = FreeBytes - Engine.WindowsReserve;
                long byShrink = ShrinkMinimum > 0 ? PartitionSize - ShrinkMinimum - Engine.ShrinkMargin : byFree;
                return Math.Max(0, Math.Min(Engine.MaxBytes, Math.Min(byFree, byShrink)));
            }
        }
    }

    sealed class InstallRecord
    {
        public string BootEntry;
        public string PartitionGuid;
        public int DiskNumber;
        public long Size;
        public string Version;
        /// AerOS has started on this PC at least once.
        public bool Started;
        public string Root => @"\\?\Volume" + PartitionGuid + "\\";
    }

    static class Engine
    {
        public const long GiB = 1L << 30;
        public const long MiB = 1L << 20;
        public const long MaxBytes = 32 * GiB;
        public const long WindowsReserve = 10 * GiB;
        public const long ShrinkMargin = GiB;
        const string BasicDataGuid = "{ebd0a0a2-b9e5-4433-87c0-68b6b72699c7}";
        const string RegistryKey = @"SOFTWARE\AerOS";
        const string UninstallKey = @"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\AerOS";
        public static readonly string InstallDir =
            Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.ProgramFiles), "AerOS");
        public static readonly string LogPath = Path.Combine(Path.GetTempPath(), "AerOS-Setup.log");

        public static bool DryRun;
        public static readonly List<string> Plan = new List<string>();

        [DllImport("kernel32.dll")]
        static extern bool GetFirmwareType(out int type);

        public static void Log(string line)
        {
            try { File.AppendAllText(LogPath, DateTime.Now.ToString("HH:mm:ss ") + line + Environment.NewLine); }
            catch { }
        }

        public static bool IsElevated()
        {
            using var identity = WindowsIdentity.GetCurrent();
            return new WindowsPrincipal(identity).IsInRole(WindowsBuiltInRole.Administrator);
        }

        // ---- Running tools ----------------------------------------------

        public static string Run(string file, string arguments, bool changes = true)
        {
            if (changes && DryRun)
            {
                Plan.Add(file + " " + arguments);
                return "";
            }
            Log("> " + file + " " + arguments);
            var start = new ProcessStartInfo(file, arguments)
            {
                UseShellExecute = false,
                CreateNoWindow = true,
                RedirectStandardOutput = true,
                RedirectStandardError = true,
                StandardOutputEncoding = Encoding.UTF8,
            };
            using var process = Process.Start(start);
            string output = process.StandardOutput.ReadToEnd();
            string error = process.StandardError.ReadToEnd();
            process.WaitForExit();
            Log(output.Trim());
            if (process.ExitCode != 0)
            {
                Log("exit " + process.ExitCode + ": " + error.Trim());
                throw new SetupException(Path.GetFileName(file) + " failed: " + FirstLine(error.Length > 0 ? error : output));
            }
            return output;
        }

        /// Runs a PowerShell script (the Storage cmdlets do the disk work).
        public static string PowerShell(string script, bool changes = true)
        {
            if (changes && DryRun)
            {
                Plan.Add("PowerShell: " + script);
                return "";
            }
            string encoded = Convert.ToBase64String(Encoding.Unicode.GetBytes(
                "$ErrorActionPreference='Stop'; $ProgressPreference='SilentlyContinue'; " + script));
            return Run("powershell.exe", "-NoProfile -NonInteractive -ExecutionPolicy Bypass -EncodedCommand " + encoded, false);
        }

        static string BcdEdit(string arguments, bool changes = true) =>
            Run(Path.Combine(Environment.SystemDirectory, "bcdedit.exe"), arguments, changes);

        static string FirstLine(string text) =>
            text.Split(new[] { '\r', '\n' }, StringSplitOptions.RemoveEmptyEntries).FirstOrDefault()?.Trim() ?? "unknown error";

        static Dictionary<string, string> Fields(string output)
        {
            var fields = new Dictionary<string, string>();
            foreach (var line in output.Split('\n'))
            {
                int equals = line.IndexOf('=');
                if (equals > 0)
                    fields[line.Substring(0, equals).Trim()] = line.Substring(equals + 1).Trim();
            }
            return fields;
        }

        // ---- Checks -----------------------------------------------------

        public static SystemInfo Inspect()
        {
            var info = new SystemInfo { Elevated = IsElevated() };
            info.Uefi = GetFirmwareType(out int type) && type == 2;
            info.SecureBoot = ReadSecureBoot();
            info.Installed = ReadRecord();
            try
            {
                info.FreeBytes = new DriveInfo("C").AvailableFreeSpace;
                var fields = Fields(PowerShell(
                    "$p = Get-Partition -DriveLetter C; $d = Get-Disk -Number $p.DiskNumber; " +
                    "'disk=' + $p.DiskNumber; 'number=' + $p.PartitionNumber; 'offset=' + $p.Offset; 'size=' + $p.Size; " +
                    "'style=' + $d.PartitionStyle; 'name=' + $d.FriendlyName; 'bus=' + $d.BusType; " +
                    "try { 'min=' + (Get-PartitionSupportedSize -DiskNumber $p.DiskNumber -PartitionNumber $p.PartitionNumber).SizeMin } catch { 'min=-1' }",
                    changes: false));
                info.DiskNumber = int.Parse(fields["disk"]);
                info.PartitionNumber = int.Parse(fields["number"]);
                info.PartitionOffset = long.Parse(fields["offset"]);
                info.PartitionSize = long.Parse(fields["size"]);
                info.ShrinkMinimum = long.Parse(fields["min"]);
                info.Gpt = fields["style"] == "GPT";
                info.DiskName = fields["name"];
                info.BusType = fields["bus"];
            }
            catch (Exception error)
            {
                info.Problem = "Couldn't read the disk layout: " + error.Message;
            }
            info.BitLocker = ReadBitLocker();
            return info;
        }

        static bool? ReadSecureBoot()
        {
            using var key = Registry.LocalMachine.OpenSubKey(@"SYSTEM\CurrentControlSet\Control\SecureBoot\State");
            return key?.GetValue("UEFISecureBootEnabled") is int value ? value != 0 : (bool?)null;
        }

        public static bool? ReadBitLocker()
        {
            try
            {
                var fields = Fields(PowerShell(
                    "$v = Get-CimInstance -Namespace root/CIMV2/Security/MicrosoftVolumeEncryption -ClassName Win32_EncryptableVolume -Filter \"DriveLetter='C:'\" -ErrorAction SilentlyContinue; " +
                    "if ($v) { 'status=' + $v.ProtectionStatus } else { $s = (New-Object -ComObject Shell.Application).NameSpace('C:').Self.ExtendedProperty('System.Volume.BitLockerProtection'); 'shell=' + $s }",
                    changes: false));
                if (fields.TryGetValue("status", out var status))
                    return status == "1";
                if (fields.TryGetValue("shell", out var shell))
                    return shell == "1" || shell == "3" || shell == "5";
            }
            catch { }
            return null;
        }

        public static InstallRecord ReadRecord()
        {
            using var key = Registry.LocalMachine.OpenSubKey(RegistryKey);
            if (key?.GetValue("BootEntry") is not string entry)
                return null;
            return new InstallRecord
            {
                BootEntry = entry,
                PartitionGuid = key.GetValue("PartitionGuid") as string,
                DiskNumber = key.GetValue("DiskNumber") is int disk ? disk : -1,
                Size = key.GetValue("Size") is long size ? size : 0,
                Version = key.GetValue("Version") as string,
                Started = key.GetValue("Started") is int started && started != 0,
            };
        }

        /// Reasons setup can't go ahead (empty = fine).
        public static List<string> Blockers(SystemInfo info, long wanted)
        {
            var blockers = new List<string>();
            if (!info.Uefi)
                blockers.Add("This PC starts in legacy BIOS mode. AerOS needs UEFI.");
            if (!Environment.Is64BitOperatingSystem)
                blockers.Add("AerOS needs a 64-bit PC.");
            if (info.Problem != null)
                blockers.Add(info.Problem);
            else if (!info.Gpt)
                blockers.Add("Windows's disk uses the old MBR layout. AerOS needs GPT.");
            if (info.Installed != null)
                blockers.Add("AerOS is already installed. Uninstall it first.");
            if (info.Problem == null && wanted > info.MaxAerOSBytes)
                blockers.Add(info.FreeBytes - WindowsReserve < wanted
                    ? "Not enough free space on C: (AerOS needs " + Gb(wanted) + ", and Windows keeps " + Gb(WindowsReserve) + ")."
                    : "Windows can only shrink C: by " + Gb(info.MaxAerOSBytes) + " right now (AerOS needs " + Gb(wanted) + "). Restart the PC and try again.");
            return blockers;
        }

        public static string Gb(long bytes) => (bytes / (double)GiB).ToString("0.#") + " GB";

        // ---- Install ----------------------------------------------------

        /// The number that approves AerOS's key on the blue screen, when this
        /// PC checks signatures at start (Secure Boot).
        public static string TrustPin;

        public static void Install(SystemInfo info, long wanted, Release release, Action<int, string> progress)
        {
            // Everything is here and checked before the disk changes.
            using var files = DryRun ? null : release.Download((done, text) => progress(done * 30 / 100, text));
            Log("install " + release?.Version + ", " + wanted + " bytes, disk " + info.DiskNumber + " partition " + info.PartitionNumber);
            long newWindowsSize = (info.PartitionSize - wanted) / MiB * MiB;
            long aerosSize = info.PartitionSize - newWindowsSize;
            long aerosOffset = info.PartitionOffset + newWindowsSize;
            string bootEntry = null, partitionGuid = null, letter = null;
            bool shrunk = false;
            try
            {
                progress(31, "Making room on drive C:");
                PowerShell("Resize-Partition -DiskNumber " + info.DiskNumber + " -PartitionNumber " + info.PartitionNumber + " -Size " + newWindowsSize);
                shrunk = true;

                progress(36, "Creating the AerOS partition");
                var fields = Fields(PowerShell(
                    "$p = New-Partition -DiskNumber " + info.DiskNumber + " -Offset " + aerosOffset + " -Size " + aerosSize + " -GptType '" + BasicDataGuid + "'; " +
                    "$p | Add-PartitionAccessPath -AssignDriveLetter; $p = Get-Partition -DiskNumber " + info.DiskNumber + " -PartitionNumber $p.PartitionNumber; " +
                    "Format-Volume -Partition $p -FileSystem FAT32 -NewFileSystemLabel AEROS -Confirm:$false -Force | Out-Null; " +
                    "'guid=' + $p.Guid; 'letter=' + $p.DriveLetter; 'offset=' + $p.Offset; 'size=' + $p.Size; " +
                    "'sector=' + (Get-Disk -Number " + info.DiskNumber + ").LogicalSectorSize"));
                partitionGuid = DryRun ? "{partition}" : fields["guid"];
                letter = DryRun ? "A" : fields["letter"];
                if (string.IsNullOrEmpty(letter) || letter[0] == 0)
                    throw new SetupException("Windows didn't give the new partition a drive letter.");

                progress(40, "Copying AerOS");
                if (DryRun)
                    Plan.Add("copy the AerOS files to " + letter + ":\\");
                else
                    Payload.Extract(files, letter + ":\\", (done, total, name) =>
                        progress(40 + (int)(45 * done / Math.Max(1, total)), "Copying AerOS (" + Gb(done) + " of " + Gb(total) + ")"));

                progress(86, "Making room for your files");
                if (DryRun)
                    Plan.Add("create " + letter + ":\\HOME, AerOS's home folder");
                else
                    CreateHome(letter + ":\\");

                progress(90, "Hiding the AerOS partition from File Explorer");
                PowerShell("$p = Get-Partition | Where-Object Guid -eq '" + partitionGuid + "'; " +
                    "$p | Remove-PartitionAccessPath -AccessPath '" + letter + ":\\'; $p | Set-Partition -NoDefaultDriveLetter $true");

                progress(93, "Adding AerOS to this PC's boot list");
                if (DryRun)
                    Plan.Add("add \\EFI\\BOOT\\shimx64.efi on the new partition to the boot list, after Windows");
                else
                {
                    bootEntry = Firmware.Add(info.DiskNumber, Guid.Parse(partitionGuid), uint.Parse(fields["sector"]),
                        ulong.Parse(fields["offset"]), ulong.Parse(fields["size"]));
                }

                progress(96, "Adding AerOS to the Start menu");
                InstallTools(new InstallRecord
                {
                    BootEntry = bootEntry,
                    PartitionGuid = partitionGuid,
                    DiskNumber = info.DiskNumber,
                    Size = aerosSize,
                    Version = release?.Version ?? Program.Version,
                });
                if (info.SecureBoot == true)
                    TrustPin = DryRun ? "12345678" : Firmware.AskForTrust();
                files?.Dispose();
                if (!DryRun)
                    Release.Forget();
                progress(100, "AerOS is installed");
            }
            catch (Exception error)
            {
                Log("install failed: " + error);
                progress(-1, "Undoing the changes");
                try { RemoveTools(); } catch (Exception undo) { Log("undo tools: " + undo); }
                try
                {
                    if (bootEntry != null)
                        Firmware.Remove(bootEntry);
                }
                catch (Exception undo) { Log("undo boot list: " + undo); }
                try
                {
                    if (partitionGuid != null)
                        PowerShell("Get-Partition | Where-Object Guid -eq '" + partitionGuid + "' | Remove-Partition -Confirm:$false");
                    else if (shrunk)
                        PowerShell("Get-Partition -DiskNumber " + info.DiskNumber + " -Offset " + aerosOffset + " -ErrorAction SilentlyContinue | Remove-Partition -Confirm:$false");
                    if (shrunk)
                        GrowWindows(info.DiskNumber, info.PartitionNumber);
                }
                catch (Exception undo)
                {
                    Log("undo failed: " + undo);
                    throw new SetupException(error.Message + " Setup couldn't undo everything: check drive C: in Disk Management.");
                }
                throw;
            }
        }

        /// The user's files live in HOME, one file AerOS formats and mounts as
        /// /home on its first start (a FAT32 file stops just short of 4 GiB).
        static void CreateHome(string root)
        {
            long free = new DriveInfo(root).AvailableFreeSpace;
            // Room stays free for AerOS's updates, which need a second copy of it.
            long size = Math.Min(free - 512 * MiB, 4 * GiB - MiB) / MiB * MiB;
            if (size < 64 * MiB)
            {
                Log("no room for HOME (" + free + " bytes free)");
                return;
            }
            using (var file = new FileStream(Path.Combine(root, "HOME"), FileMode.CreateNew, FileAccess.Write))
            {
                file.SetLength(size);
                var marker = Encoding.ASCII.GetBytes("AEROS-DATA-BLANK");
                file.Write(marker, 0, marker.Length);
            }
            Log("HOME " + size + " bytes");
        }

        static void GrowWindows(int disk, int partition) =>
            PowerShell("$s = Get-PartitionSupportedSize -DiskNumber " + disk + " -PartitionNumber " + partition + "; " +
                "Resize-Partition -DiskNumber " + disk + " -PartitionNumber " + partition + " -Size $s.SizeMax");

        /// AerOS.exe (this program without the AerOS files), shortcuts, the
        /// uninstall entry and the record of what was installed.
        static void InstallTools(InstallRecord record)
        {
            string exe = Path.Combine(InstallDir, "AerOS.exe");
            if (DryRun)
            {
                Plan.Add("copy the program (without the AerOS files) to " + exe);
                Plan.Add("Start menu + desktop shortcuts, uninstall entry, HKLM\\" + RegistryKey);
                return;
            }
            Directory.CreateDirectory(InstallDir);
            File.Copy(Program.ExePath, exe, true);
            using (var key = Registry.LocalMachine.CreateSubKey(RegistryKey))
            {
                key.SetValue("BootEntry", record.BootEntry);
                key.SetValue("PartitionGuid", record.PartitionGuid);
                key.SetValue("DiskNumber", record.DiskNumber, RegistryValueKind.DWord);
                key.SetValue("Size", record.Size, RegistryValueKind.QWord);
                key.SetValue("Version", record.Version);
                key.SetValue("Started", 0, RegistryValueKind.DWord);
            }
            using (var key = Registry.LocalMachine.CreateSubKey(UninstallKey))
            {
                key.SetValue("DisplayName", "AerOS");
                key.SetValue("DisplayVersion", record.Version);
                key.SetValue("Publisher", "AerOS");
                key.SetValue("DisplayIcon", exe);
                key.SetValue("InstallLocation", InstallDir);
                key.SetValue("UninstallString", "\"" + exe + "\" --uninstall");
                key.SetValue("EstimatedSize", (int)(record.Size / 1024), RegistryValueKind.DWord);
                key.SetValue("NoModify", 1, RegistryValueKind.DWord);
                key.SetValue("NoRepair", 1, RegistryValueKind.DWord);
            }
            string programs = Environment.GetFolderPath(Environment.SpecialFolder.CommonPrograms);
            string desktop = Environment.GetFolderPath(Environment.SpecialFolder.CommonDesktopDirectory);
            Shortcut(Path.Combine(desktop, "AerOS.lnk"), exe, "--restart", "Restart into AerOS");
            Shortcut(Path.Combine(programs, "AerOS.lnk"), exe, "--restart", "Restart into AerOS");
            Shortcut(Path.Combine(programs, "Uninstall AerOS.lnk"), exe, "--uninstall", "Remove AerOS from this PC");
            // Runs `--settle` at every Windows start until AerOS has started once.
            PowerShell("$a = New-ScheduledTaskAction -Execute '\"" + exe.Replace("'", "''") + "\"' -Argument '--settle'; " +
                "$s = New-ScheduledTaskSettingsSet -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries; " +
                "Register-ScheduledTask -TaskName '" + TaskName + "' -Action $a -Settings $s -Trigger (New-ScheduledTaskTrigger -AtStartup) -User SYSTEM -RunLevel Highest -Force | Out-Null");
        }

        const string TaskName = "AerOS start menu";

        static void RemoveTask()
        {
            try { PowerShell("Unregister-ScheduledTask -TaskName '" + TaskName + "' -Confirm:$false -ErrorAction SilentlyContinue"); }
            catch (SetupException error) { Log("task: " + error.Message); }
        }

        static void RemoveTools()
        {
            if (DryRun)
                return;
            RemoveTask();
            string programs = Environment.GetFolderPath(Environment.SpecialFolder.CommonPrograms);
            string desktop = Environment.GetFolderPath(Environment.SpecialFolder.CommonDesktopDirectory);
            foreach (var link in new[] { Path.Combine(desktop, "AerOS.lnk"), Path.Combine(programs, "AerOS.lnk"), Path.Combine(programs, "Uninstall AerOS.lnk") })
                try { File.Delete(link); } catch { }
            Registry.LocalMachine.DeleteSubKeyTree(UninstallKey, false);
            Registry.LocalMachine.DeleteSubKeyTree(RegistryKey, false);
        }

        static void Shortcut(string path, string target, string arguments, string description)
        {
            var shellType = Type.GetTypeFromProgID("WScript.Shell");
            dynamic shell = Activator.CreateInstance(shellType);
            dynamic link = shell.CreateShortcut(path);
            link.TargetPath = target;
            link.Arguments = arguments;
            link.Description = description;
            link.IconLocation = target + ",0";
            link.WorkingDirectory = Path.GetDirectoryName(target);
            link.Save();
        }

        // ---- Restart and uninstall ------------------------------------------

        /// The PC checks signatures and the user hasn't approved AerOS's key yet
        /// (as far as can be told: AerOS has never started).
        public static bool NeedsTrust(InstallRecord record) =>
            record != null && !record.Started && record.BootEntry.StartsWith("Boot") && ReadSecureBoot() == true;

        /// Restarts straight into AerOS, once. Until AerOS has started, the PC
        /// also goes back to it after the blue approval screen; `Settle` undoes
        /// that if the approval was missed. Not with BitLocker: starting Windows
        /// through the menu makes it ask for the recovery key.
        public static void RestartIntoAerOS(InstallRecord record)
        {
            if (record.BootEntry.StartsWith("{"))
                BcdEdit("/set {fwbootmgr} bootsequence " + record.BootEntry);
            else
            {
                var next = Encoding.ASCII.GetBytes("# GRUB Environment Block\nnext=aeros\n".PadRight(1024, '#'));
                File.WriteAllBytes(record.Root + @"EFI\ubuntu\menu\next.env", next);
                if (NeedsTrust(record) && ReadBitLocker() != true)
                    Firmware.Place(record.BootEntry, first: true);
                if (!Firmware.IsFirst(record.BootEntry))
                    Firmware.StartOnce(record.BootEntry);
            }
            Run(Path.Combine(Environment.SystemDirectory, "shutdown.exe"), "/r /t 0");
        }

        /// At Windows's start: once AerOS has started (it leaves BOOTMENU.CFG),
        /// its start menu goes first in the boot list. Before that Windows does,
        /// so a PC AerOS can't start on always starts Windows.
        public static void Settle()
        {
            var record = ReadRecord();
            if (record == null || !record.BootEntry.StartsWith("Boot"))
            {
                RemoveTask();
                return;
            }
            bool started = File.Exists(record.Root + "BOOTMENU.CFG");
            Firmware.Place(record.BootEntry, first: started && ReadBitLocker() != true);
            Log("settle started=" + started);
            if (!started)
                return;
            using (var key = Registry.LocalMachine.OpenSubKey(RegistryKey, true))
                key.SetValue("Started", 1, RegistryValueKind.DWord);
            RemoveTask();
        }

        public static void Uninstall(InstallRecord record, Action<int, string> progress)
        {
            Log("uninstall " + record.BootEntry + " " + record.PartitionGuid);
            progress(5, "Removing AerOS from the boot menu");
            try
            {
                if (record.BootEntry.StartsWith("{"))
                    BcdEdit("/delete " + record.BootEntry + " /cleanup");
                else
                {
                    Firmware.Remove(record.BootEntry);
                    Firmware.ForgetTrustRequest();
                }
            }
            catch (SetupException error) { Log("boot entry already gone? " + error.Message); }

            progress(30, "Deleting the AerOS partition");
            var fields = Fields(PowerShell(
                "$p = Get-Partition | Where-Object Guid -eq '" + record.PartitionGuid + "'; " +
                "if ($p) { $p | Remove-Partition -Confirm:$false; 'removed=1' } else { 'removed=0' }; " +
                "$c = Get-Partition -DriveLetter C; 'disk=' + $c.DiskNumber; 'number=' + $c.PartitionNumber"));

            progress(60, "Giving the space back to drive C:");
            if (fields.TryGetValue("disk", out var disk) && fields.TryGetValue("number", out var number))
            {
                try { GrowWindows(int.Parse(disk), int.Parse(number)); }
                catch (SetupException error) { Log("couldn't extend C: " + error.Message); }
            }

            progress(85, "Removing shortcuts");
            if (!DryRun)
            {
                RemoveTools();
                // The running AerOS.exe can't delete itself: a short-lived cmd does.
                Process.Start(new ProcessStartInfo("cmd.exe",
                    "/c ping -n 3 127.0.0.1 >nul & rmdir /s /q \"" + InstallDir + "\"")
                { CreateNoWindow = true, UseShellExecute = false });
            }
            progress(100, "AerOS has been removed");
        }

        // ---- Bootable USB -----------------------------------------------------

        /// USB disks that aren't holding Windows.
        public static List<UsbDrive> UsbDrives()
        {
            var drives = new List<UsbDrive>();
            string output = PowerShell(
                "Get-Disk | Where-Object { $_.BusType -eq 'USB' -and -not $_.IsSystem -and -not $_.IsBoot } | ForEach-Object { " +
                "'drive=' + $_.Number + '|' + $_.Size + '|' + $_.FriendlyName }", changes: false);
            foreach (var line in output.Split('\n'))
            {
                if (!line.StartsWith("drive="))
                    continue;
                var parts = line.Substring(6).Trim().Split(new[] { '|' }, 3);
                if (parts.Length == 3 && int.TryParse(parts[0], out int number) && long.TryParse(parts[1], out long size))
                    drives.Add(new UsbDrive { Number = number, Size = size, Name = parts[2] });
            }
            return drives;
        }

        /// Erases the stick and writes AerOS to it so any UEFI PC can start it.
        public static void MakeUsb(UsbDrive drive, Release release, Action<int, string> progress)
        {
            Log("usb disk " + drive.Number + " " + drive.Name + " " + drive.Size);
            using var files = DryRun ? null : release.Download((done, text) => progress(done * 30 / 100, text));
            // Disk numbers are reused: the disk erased must still be the stick
            // the user picked (same size and name), not one plugged in since.
            string expectedName = drive.Name.Replace("'", "''");
            progress(31, "Erasing " + drive.Name);
            long size = Math.Min(drive.Size - 4 * MiB, 32 * GiB) / MiB * MiB;
            var fields = Fields(PowerShell(
                "$d = Get-Disk -Number " + drive.Number + "; if ($d.BusType -ne 'USB' -or $d.IsSystem -or $d.IsBoot) { throw 'not a USB stick' }; " +
                "if ($d.Size -ne " + drive.Size + " -or $d.FriendlyName -ne '" + expectedName + "') { throw 'the USB stick changed' }; " +
                "if ($d.PartitionStyle -ne 'RAW') { Clear-Disk -Number " + drive.Number + " -RemoveData -RemoveOEM -Confirm:$false }; " +
                "Initialize-Disk -Number " + drive.Number + " -PartitionStyle GPT; " +
                "$p = New-Partition -DiskNumber " + drive.Number + " -Size " + size + " -GptType '" + BasicDataGuid + "' -AssignDriveLetter; " +
                "Format-Volume -Partition $p -FileSystem FAT32 -NewFileSystemLabel AEROS -Confirm:$false -Force | Out-Null; " +
                "$p = Get-Partition -DiskNumber " + drive.Number + " -PartitionNumber $p.PartitionNumber; 'letter=' + $p.DriveLetter"));
            string letter = DryRun ? "U" : fields.TryGetValue("letter", out var found) ? found : "";
            if (string.IsNullOrEmpty(letter))
                throw new SetupException("Windows didn't give the USB stick a drive letter.");

            progress(36, "Copying AerOS");
            if (DryRun)
                Plan.Add("extract the AerOS files to " + letter + ":\\");
            else
                Payload.Extract(files, letter + ":\\", (done, total, name) =>
                    progress(36 + (int)(55 * done / Math.Max(1, total)), "Copying AerOS (" + Gb(done) + " of " + Gb(total) + ")"));

            progress(92, "Making room for your files");
            if (DryRun)
                Plan.Add("create " + letter + ":\\HOME");
            else
                CreateHome(letter + ":\\");
            files?.Dispose();
            if (!DryRun)
                Release.Forget();
            progress(100, "Your AerOS USB stick is ready");
        }
    }

    sealed class UsbDrive
    {
        public int Number;
        public long Size;
        public string Name;
    }

    sealed class SetupException : Exception
    {
        public SetupException(string message) : base(message) { }
    }
}
