namespace AerOSSetup
{
    /// The SHA-256 of the AerOS files archive this program was built with.
    /// tools\build-installer.ps1 fills it in for the build only, before the
    /// program is signed, so the signature covers the archive too. Empty in
    /// the source: a copy without it refuses to install anything.
    static class PayloadHash
    {
        public const string Expected = "";
    }
}
