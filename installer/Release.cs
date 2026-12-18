using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using System.Net;
using System.Reflection;
using System.Security.Cryptography;
using System.Security.Cryptography.X509Certificates;
using System.Text;
using System.Text.RegularExpressions;

namespace AerOSSetup
{
    /// The newest AerOS, as its signed list (AerOS-Release.txt) describes it.
    /// The list and the files come from GitHub, which is not trusted: the list
    /// must carry AerOS's own signature, and the files must match the list.
    sealed class Release
    {
        const string Latest = "https://github.com/Vrixxy/AerOS/releases/latest/download/";
        const string Tagged = "https://github.com/Vrixxy/AerOS/releases/download/";
        const string ListName = "AerOS-Release.txt";
        const int MaxList = 16 * 1024;
        const long MaxFile = 2L << 30;

        /// What this program understands. A list that asks for more means the
        /// install steps changed and this copy is too old.
        const int SetupLevel = 1;
        /// The oldest AerOS this copy installs, so an old signed list with
        /// known holes can't be handed out again. Raised with each new Setup.
        const ulong OldestRelease = 2026121700;

        public ulong Number;
        public string Version;
        public string FileName;
        public long FileSize;
        public string FileHash;
        public long UnpackedBytes;
        string from;

        /// `--from <folder or address>` takes the list and files from somewhere
        /// else (a USB stick, the tests); the signature is checked all the same.
        public static string Source;

        public static X509Certificate2 Key()
        {
            using var stream = Assembly.GetExecutingAssembly().GetManifestResourceStream("aeros.der");
            var bytes = new byte[stream.Length];
            stream.Read(bytes, 0, bytes.Length);
            return new X509Certificate2(bytes);
        }

        public static Release Fetch()
        {
            string from = Source == null ? Latest : Source.TrimEnd('/', '\\') + "/";
            byte[] list = Small(from + ListName), signature = Small(from + ListName + ".sig");
            using (var key = Key())
            using (var rsa = key.GetRSAPublicKey())
                if (!rsa.VerifyData(list, signature, HashAlgorithmName.SHA256, RSASignaturePadding.Pkcs1))
                    throw new SetupException("The AerOS download isn't signed by AerOS, so Setup won't use it. Try again later.");
            var release = Parse(Encoding.ASCII.GetString(list));
            release.from = Source == null ? Tagged + "v" + release.Version + "/" : from;
            return release;
        }

        static Release Parse(string text)
        {
            var fields = new Dictionary<string, string>();
            foreach (var line in text.Split('\n').Select(l => l.Trim()))
            {
                int equals = line.IndexOf('=');
                if (equals > 0)
                    fields[line.Substring(0, equals)] = line.Substring(equals + 1);
            }
            string Field(string name, string pattern) =>
                fields.TryGetValue(name, out var value) && Regex.IsMatch(value, "^(?:" + pattern + ")$")
                    ? value
                    : throw new SetupException("The AerOS download list is damaged. Try again later.");
            if (int.Parse(Field("setup", "[0-9]{1,6}")) > SetupLevel)
                throw new SetupException("This copy of AerOS Setup is too old for the newest AerOS. Download Setup again from the AerOS page.");
            var release = new Release
            {
                Number = ulong.Parse(Field("release", "[0-9]{10}")),
                Version = Field("version", @"[0-9]{1,4}(\.[0-9]{1,4}){1,2}"),
                FileName = Field("file", "[A-Za-z0-9-]{1,60}\\.zip"),
                FileSize = long.Parse(Field("size", "[0-9]{1,12}")),
                FileHash = Field("sha256", "[0-9a-f]{64}"),
                UnpackedBytes = long.Parse(Field("unpacked", "[0-9]{1,12}")),
            };
            if (release.Number < OldestRelease)
                throw new SetupException("The AerOS download is older than this Setup allows. Try again later.");
            if (release.FileSize <= 0 || release.FileSize > MaxFile || release.UnpackedBytes > 16 * Engine.GiB)
                throw new SetupException("The AerOS download list is damaged. Try again later.");
            return release;
        }

        static HttpWebRequest Request(string address)
        {
            ServicePointManager.SecurityProtocol |= SecurityProtocolType.Tls12;
            var request = (HttpWebRequest)WebRequest.Create(address);
            request.UserAgent = "AerOS-Setup";
            request.Timeout = request.ReadWriteTimeout = 30000;
            return request;
        }

        static bool IsWeb(string address) => address.StartsWith("http://") || address.StartsWith("https://");

        static byte[] Small(string address)
        {
            try
            {
                using var response = IsWeb(address) ? Request(address).GetResponse() : null;
                using var input = response != null ? response.GetResponseStream() : File.OpenRead(address);
                using var output = new MemoryStream();
                var buffer = new byte[4096];
                int read;
                while ((read = input.Read(buffer, 0, buffer.Length)) > 0)
                {
                    if (output.Length + read > MaxList)
                        throw new SetupException("The AerOS download list is damaged. Try again later.");
                    output.Write(buffer, 0, read);
                }
                return output.ToArray();
            }
            catch (Exception error) when (error is WebException || error is IOException || error is UnauthorizedAccessException)
            {
                Engine.Log("fetch " + address + ": " + error.Message);
                throw new SetupException("Setup couldn't reach the AerOS download. Check your internet connection and try again.");
            }
        }

        static string Folder => Path.Combine(Engine.InstallDir, "download");

        /// Downloads the AerOS files (going on where a broken download
        /// stopped), checks them and returns them open, so nothing can change
        /// them between the check and the copy.
        public FileStream Download(Action<int, string> progress)
        {
            // Under Program Files, where only administrators can write.
            Directory.CreateDirectory(Folder);
            string path = Path.Combine(Folder, FileHash.Substring(0, 16) + ".zip");
            foreach (var old in Directory.GetFiles(Folder))
                if (!string.Equals(old, path, StringComparison.OrdinalIgnoreCase))
                    File.Delete(old);
            long room = new DriveInfo(Path.GetPathRoot(Folder)).AvailableFreeSpace;
            long have = File.Exists(path) ? new FileInfo(path).Length : 0;
            if (room < FileSize - have + 256 * Engine.MiB)
                throw new SetupException("Not enough free space on C: to download AerOS (" + Engine.Gb(FileSize) + ").");
            for (int failures = 0; ; )
            {
                long before = File.Exists(path) ? new FileInfo(path).Length : 0;
                try
                {
                    if (before > FileSize)
                        File.Delete(path);
                    else if (before < FileSize)
                        Continue(path, before, progress);
                    if (new FileInfo(path).Length == FileSize)
                        break;
                }
                catch (Exception error) when (error is WebException || error is IOException)
                {
                    Engine.Log("download: " + error.Message);
                }
                // Only tries that got nothing count: a slow connection that
                // keeps dropping still gets there.
                failures = File.Exists(path) && new FileInfo(path).Length > before ? 0 : failures + 1;
                if (failures >= 5)
                    throw new SetupException("The download stopped. Check your internet connection and start Setup again: it goes on where it stopped.");
                System.Threading.Thread.Sleep(2000 * failures);
            }
            var file = new FileStream(path, FileMode.Open, FileAccess.Read, FileShare.Read, 1 << 20);
            if (Hash(file, progress) == FileHash)
                return file;
            file.Dispose();
            File.Delete(path);
            throw new SetupException("The AerOS files didn't arrive in one piece. Start Setup again to download them once more.");
        }

        void Continue(string path, long have, Action<int, string> progress)
        {
            string address = from + FileName;
            HttpWebResponse response = null;
            Stream input;
            if (IsWeb(address))
            {
                var request = Request(address);
                if (have > 0)
                    request.AddRange(have);
                response = (HttpWebResponse)request.GetResponse();
                if (response.StatusCode != HttpStatusCode.PartialContent)
                    have = 0;
                input = response.GetResponseStream();
            }
            else
            {
                input = File.OpenRead(address);
                input.Seek(have, SeekOrigin.Begin);
            }
            using (response)
            using (input)
            using (var output = new FileStream(path, FileMode.OpenOrCreate, FileAccess.Write, FileShare.None))
            {
                output.SetLength(have);
                output.Seek(have, SeekOrigin.Begin);
                var buffer = new byte[1 << 18];
                int read;
                while (have < FileSize && (read = input.Read(buffer, 0, (int)Math.Min(buffer.Length, FileSize - have))) > 0)
                {
                    output.Write(buffer, 0, read);
                    have += read;
                    progress((int)(have * 100 / FileSize), "Downloading AerOS " + Version + " (" + have / Engine.MiB + " of " + FileSize / Engine.MiB + " MB)");
                }
            }
        }

        static string Hash(Stream file, Action<int, string> progress)
        {
            using var sha = SHA256.Create();
            var buffer = new byte[1 << 20];
            long done = 0;
            int read;
            while ((read = file.Read(buffer, 0, buffer.Length)) > 0)
            {
                sha.TransformBlock(buffer, 0, read, null, 0);
                done += read;
                progress(100, "Checking the AerOS files (" + done * 100 / Math.Max(1, file.Length) + "%)");
            }
            sha.TransformFinalBlock(buffer, 0, 0);
            return string.Concat(sha.Hash.Select(value => value.ToString("x2")));
        }

        public static void Forget()
        {
            try { Directory.Delete(Folder, true); } catch (Exception error) { Engine.Log("download folder: " + error.Message); }
        }
    }
}
