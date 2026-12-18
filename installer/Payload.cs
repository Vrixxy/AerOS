using System;
using System.IO;
using System.IO.Compression;
using System.Linq;

namespace AerOSSetup
{
    /// Unpacks the AerOS files. Callers pass the open file `Release.Download`
    /// checked.
    static class Payload
    {
        public static void Extract(Stream file, string root, Action<long, long, string> progress)
        {
            file.Seek(0, SeekOrigin.Begin);
            using var archive = new ZipArchive(file, ZipArchiveMode.Read, true);
            long total = archive.Entries.Sum(entry => entry.Length), done = 0;
            string home = Path.GetFullPath(root);
            var buffer = new byte[1 << 20];
            foreach (var entry in archive.Entries.Where(e => !e.FullName.EndsWith("/")))
            {
                string target = Path.GetFullPath(Path.Combine(root, entry.FullName.Replace('/', '\\')));
                if (!target.StartsWith(home, StringComparison.OrdinalIgnoreCase))
                    throw new SetupException("The AerOS files are damaged. Download Setup again.");
                Directory.CreateDirectory(Path.GetDirectoryName(target));
                using var input = entry.Open();
                using var output = new FileStream(target, FileMode.Create, FileAccess.Write, FileShare.None, 1 << 20, FileOptions.WriteThrough);
                int read;
                while ((read = input.Read(buffer, 0, buffer.Length)) > 0)
                {
                    output.Write(buffer, 0, read);
                    done += read;
                    progress(done, total, entry.FullName);
                }
            }
        }
    }
}
