using System;
using System.Collections.Generic;
using System.ComponentModel;
using System.IO;
using System.Linq;
using System.Runtime.InteropServices;
using System.Security.Cryptography;
using System.Text;
using Microsoft.Win32.SafeHandles;

namespace AerOSSetup
{
    /// The PC's own boot list (UEFI variables), and the request that has shim
    /// ask the user to trust AerOS's key at the next start.
    static class Firmware
    {
        const string Global = "{8be4df61-93ca-11d2-aa0d-00e098032b8c}";
        static readonly Guid Shim = new Guid("605dab50-e046-4300-abb6-3dd810dd8b23");
        static readonly Guid X509 = new Guid("a5c059a1-94e4-4aa7-87b5-ab155c2bf072");
        /// Kept without power, and readable before and after the system starts.
        const uint Persistent = 7;
        const string Title = "AerOS";

        [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
        static extern uint GetFirmwareEnvironmentVariableW(string name, string guid, byte[] buffer, uint size);

        [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
        static extern bool SetFirmwareEnvironmentVariableExW(string name, string guid, byte[] value, uint size, uint attributes);

        [DllImport("kernel32.dll")]
        static extern IntPtr GetCurrentProcess();

        [DllImport("advapi32.dll", SetLastError = true)]
        static extern bool OpenProcessToken(IntPtr process, uint access, out IntPtr token);

        [DllImport("advapi32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
        static extern bool LookupPrivilegeValueW(string system, string name, out long luid);

        [DllImport("kernel32.dll")]
        static extern bool CloseHandle(IntPtr handle);

        [StructLayout(LayoutKind.Sequential, Pack = 4)]
        struct Privilege
        {
            public uint Count;
            public long Luid;
            public uint Attributes;
        }

        [DllImport("advapi32.dll", SetLastError = true)]
        static extern bool AdjustTokenPrivileges(IntPtr token, bool disableAll, ref Privilege state, uint length, IntPtr previous, IntPtr needed);

        static void Allow()
        {
            if (!OpenProcessToken(GetCurrentProcess(), 0x28, out var token))
                throw new Win32Exception();
            try
            {
                var privilege = new Privilege { Count = 1, Attributes = 2 };
                if (!LookupPrivilegeValueW(null, "SeSystemEnvironmentPrivilege", out privilege.Luid) ||
                    !AdjustTokenPrivileges(token, false, ref privilege, 0, IntPtr.Zero, IntPtr.Zero) || Marshal.GetLastWin32Error() != 0)
                    throw new SetupException("Windows doesn't let Setup change this PC's boot list.");
            }
            finally { CloseHandle(token); }
        }

        static byte[] Get(string name, string guid = Global)
        {
            Allow();
            var buffer = new byte[8192];
            uint size = GetFirmwareEnvironmentVariableW(name, guid, buffer, (uint)buffer.Length);
            return size == 0 ? null : buffer.Take((int)size).ToArray();
        }

        /// Writes a variable and reads it back; null deletes it.
        static void Set(string name, byte[] value, string guid = Global)
        {
            Allow();
            if (value == null && Get(name, guid) == null)
                return;
            if (!SetFirmwareEnvironmentVariableExW(name, guid, value, (uint)(value?.Length ?? 0), Persistent))
                throw new SetupException("This PC didn't accept the change to its boot list (" + name + ", " + new Win32Exception().Message + ").");
            var now = Get(name, guid);
            if (value == null ? now != null : now == null || !now.SequenceEqual(value))
                throw new SetupException("This PC didn't keep the change to its boot list (" + name + ").");
        }

        static string NameOf(ushort number) => "Boot" + number.ToString("X4");

        static ushort NumberOf(string entry) => Convert.ToUInt16(entry.Substring(4), 16);

        static List<ushort> Order()
        {
            var bytes = Get("BootOrder") ?? new byte[0];
            return Enumerable.Range(0, bytes.Length / 2).Select(i => BitConverter.ToUInt16(bytes, i * 2)).ToList();
        }

        static void SetOrder(IEnumerable<ushort> order) => Set("BootOrder", order.SelectMany(BitConverter.GetBytes).ToArray());

        [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
        static extern SafeFileHandle CreateFileW(string name, uint access, uint share, IntPtr security, uint disposition, uint flags, IntPtr template);

        /// The partition's number as the disk's own table (GPT) has it, which is
        /// what firmware compares. Windows's number can differ: it sorts the
        /// table by position, but goes on using the old numbers until a restart.
        static uint NumberOnDisk(int disk, Guid partition, uint sector)
        {
            using var handle = CreateFileW(@"\\.\PhysicalDrive" + disk, 0x80000000, 3, IntPtr.Zero, 3, 0, IntPtr.Zero);
            if (handle.IsInvalid)
                throw new Win32Exception();
            using var file = new FileStream(handle, FileAccess.Read, 1 << 16);
            byte[] Read(long at, int count)
            {
                var bytes = new byte[(count + (int)sector - 1) / (int)sector * (int)sector];
                file.Seek(at, SeekOrigin.Begin);
                for (int have = 0; have < bytes.Length;)
                {
                    int got = file.Read(bytes, have, bytes.Length - have);
                    if (got <= 0)
                        throw new SetupException("Setup couldn't read the disk's partition table.");
                    have += got;
                }
                return bytes;
            }
            var header = Read(sector, (int)sector);
            ulong table = BitConverter.ToUInt64(header, 72);
            uint entries = BitConverter.ToUInt32(header, 80), size = BitConverter.ToUInt32(header, 84);
            if (Encoding.ASCII.GetString(header, 0, 8) != "EFI PART" || table > 1 << 20 || entries > 1024 || size < 128 || size > 4096)
                throw new SetupException("Setup couldn't read the disk's partition table.");
            var all = Read((long)table * sector, (int)(entries * size));
            var wanted = partition.ToByteArray();
            for (int i = 0; i < entries; i++)
                if (all.Skip(i * (int)size + 16).Take(16).SequenceEqual(wanted))
                    return (uint)i + 1;
            throw new SetupException("The new AerOS partition isn't in the disk's partition table.");
        }

        /// Adds the AerOS start menu to the boot list, last, and returns its
        /// name ("Boot0009"). It carries no options: shim would read them.
        public static string Add(int disk, Guid partition, uint sector, ulong offset, ulong size)
        {
            var path = new List<byte> { 4, 1, 42, 0 };
            path.AddRange(BitConverter.GetBytes(NumberOnDisk(disk, partition, sector)));
            path.AddRange(BitConverter.GetBytes(offset / sector));
            path.AddRange(BitConverter.GetBytes(size / sector));
            path.AddRange(partition.ToByteArray());
            path.AddRange(new byte[] { 2, 2 });
            var file = Encoding.Unicode.GetBytes("\\EFI\\BOOT\\shimx64.efi\0");
            path.AddRange(new byte[] { 4, 4 });
            path.AddRange(BitConverter.GetBytes((ushort)(4 + file.Length)));
            path.AddRange(file);
            path.AddRange(new byte[] { 0x7f, 0xff, 4, 0 });
            var entry = new List<byte>(BitConverter.GetBytes(1u));
            entry.AddRange(BitConverter.GetBytes((ushort)path.Count));
            entry.AddRange(Encoding.Unicode.GetBytes(Title + "\0"));
            entry.AddRange(path);

            for (ushort free = 0; free < 0x100; free++)
            {
                if (Get(NameOf(free)) != null)
                    continue;
                Set(NameOf(free), entry.ToArray());
                SetOrder(Order().Where(n => n != free).Concat(new[] { free }));
                return NameOf(free);
            }
            throw new SetupException("This PC's boot list is full.");
        }

        /// Whether the entry is still the one Setup made (firmware and other
        /// systems reuse freed numbers).
        static bool IsOurs(string entry)
        {
            var bytes = Get(entry);
            var title = Encoding.Unicode.GetBytes(Title + "\0");
            return bytes != null && bytes.Length > 6 + title.Length && bytes.Skip(6).Take(title.Length).SequenceEqual(title);
        }

        public static void Remove(string entry)
        {
            ushort number = NumberOf(entry);
            if (!IsOurs(entry))
                return;
            if (Order().Contains(number))
                SetOrder(Order().Where(n => n != number));
            var next = Get("BootNext");
            if (next?.Length == 2 && BitConverter.ToUInt16(next, 0) == number)
                Set("BootNext", null);
            Set(entry, null);
        }

        /// Puts the start menu first in the boot list, or last. Whatever was
        /// first (Windows) stays right behind it, which is what the menu's
        /// Windows entry starts.
        public static void Place(string entry, bool first)
        {
            if (!IsOurs(entry))
                return;
            ushort number = NumberOf(entry);
            var rest = Order().Where(n => n != number);
            SetOrder(first ? new[] { number }.Concat(rest) : rest.Concat(new[] { number }));
        }

        public static bool IsFirst(string entry) => Order().FirstOrDefault() == NumberOf(entry) && Order().Count > 0;

        public static void StartOnce(string entry)
        {
            if (!IsOurs(entry))
                throw new SetupException("AerOS is missing from this PC's boot list. Remove AerOS and install it again.");
            Set("BootNext", BitConverter.GetBytes(NumberOf(entry)));
        }

        /// Asks shim to offer AerOS's key at the next start (what Linux's
        /// `mokutil --import` does). The user confirms it there by typing the
        /// returned number, so nothing inside Windows can approve a key alone.
        public static string AskForTrust()
        {
            byte[] certificate;
            using (var key = Release.Key())
                certificate = key.RawData;
            var list = new List<byte>(X509.ToByteArray());
            list.AddRange(BitConverter.GetBytes(28 + 16 + certificate.Length));
            list.AddRange(BitConverter.GetBytes(0));
            list.AddRange(BitConverter.GetBytes(16 + certificate.Length));
            list.AddRange(Shim.ToByteArray());
            list.AddRange(certificate);

            string pin = "";
            using (var random = RandomNumberGenerator.Create())
            {
                var one = new byte[1];
                while (pin.Length < 8)
                {
                    random.GetBytes(one);
                    if (one[0] < 250)
                        pin += (char)('0' + one[0] % 10);
                }
            }
            byte[] proof;
            using (var sha = SHA256.Create())
                proof = sha.ComputeHash(list.Concat(Encoding.Unicode.GetBytes(pin)).ToArray());
            Set("MokNew", list.ToArray(), Shim.ToString("B"));
            Set("MokAuth", proof, Shim.ToString("B"));
            return pin;
        }

        public static void ForgetTrustRequest()
        {
            Set("MokNew", null, Shim.ToString("B"));
            Set("MokAuth", null, Shim.ToString("B"));
        }
    }
}
