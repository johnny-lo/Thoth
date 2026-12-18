& {
    Set-StrictMode -Version 2.0
    $ErrorActionPreference = 'Stop'
    $architecture = $env:PROCESSOR_ARCHITECTURE
    if ($env:PROCESSOR_ARCHITEW6432) { $architecture = $env:PROCESSOR_ARCHITEW6432 }
    if ([Environment]::OSVersion.Platform -ne 'Win32NT' -or
        -not [Environment]::Is64BitOperatingSystem -or $architecture -ne 'AMD64') {
        throw 'Unsupported platform; use cargo install --git https://github.com/johnny-lo/Thoth --locked --bin thoth'
    }
    $base = $env:THOTH_INSTALL_BASE_URL
    if (-not $base) { $base = 'https://github.com/johnny-lo/Thoth/releases' }
    $version = $env:THOTH_INSTALL_VERSION
    if ($version) {
        if ($version -cnotmatch '^v[0-9]+\.[0-9]+\.[0-9]+\z') { throw 'Expected THOTH_INSTALL_VERSION=vX.Y.Z' }
        $release = "download/$version"
    } else { $release = 'latest/download' }
    $remote = $base -match '^https?://'
    $asset = 'thoth-x86_64-pc-windows-msvc.exe'
    [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12
    $tmp = Join-Path ([IO.Path]::GetTempPath()) ('thoth-install-' + [Guid]::NewGuid().ToString('N'))
    try {
        $null = New-Item -ItemType Directory -Path $tmp
        foreach ($name in @('SHA256SUMS', $asset)) {
            $destination = Join-Path $tmp $name
            if ($remote) {
                Invoke-WebRequest -UseBasicParsing -Uri ($base.TrimEnd('/') + "/$release/$name") -OutFile $destination
            } else {
                Copy-Item -LiteralPath (Join-Path $base "$release/$name") -Destination $destination
            }
        }
        $hashes = @(foreach ($line in [IO.File]::ReadAllLines((Join-Path $tmp 'SHA256SUMS'))) {
            if ($line -match ('^([0-9a-fA-F]{64}) [ *]' + [regex]::Escape($asset) + '$')) { $Matches[1] }
        })
        if ($hashes.Count -ne 1) { throw "Missing or invalid SHA256SUMS entry for $asset" }
        $expected = $hashes[0]
        $download = Join-Path $tmp $asset
        $actual = (Get-FileHash -LiteralPath $download -Algorithm SHA256).Hash
        if ($expected -ine $actual) { throw "SHA256 mismatch: expected $expected; actual $actual" }

        $dir = $env:THOTH_INSTALL_DIR
        if (-not $dir) { $dir = Join-Path $env:USERPROFILE '.local\bin' }
        $dir = [IO.Path]::GetFullPath($dir)
        $null = New-Item -ItemType Directory -Path $dir -Force
        Get-ChildItem -LiteralPath $dir -Filter 'thoth.old-*.exe' -File | ForEach-Object {
            Remove-Item -LiteralPath $_.FullName -Force -ErrorAction SilentlyContinue
        }
        $target = Join-Path $dir 'thoth.exe'
        try {
            Copy-Item -LiteralPath $download -Destination $target -Force
        } catch {
            if (-not (Test-Path -LiteralPath $target -PathType Leaf)) { throw }
            $oldName = 'thoth.old-' + (Get-Date -Format 'yyyyMMdd-HHmmss') + '.exe'
            if (Test-Path -LiteralPath (Join-Path $dir $oldName)) {
                $oldName = 'thoth.old-' + (Get-Date -Format 'yyyyMMdd-HHmmss') + '-' + [Guid]::NewGuid().ToString('N') + '.exe'
            }
            try { Rename-Item -LiteralPath $target -NewName $oldName } catch {
                throw "Cannot rename the old executable: $($_.Exception.Message)"
            }
            Write-Output "Old executable renamed to $oldName; delete it after the sessions using it close."
            Copy-Item -LiteralPath $download -Destination $target -Force
        }
        & $target --version
        if ($LASTEXITCODE -ne 0) { throw 'Installed thoth --version failed' }

        $fso = New-Object -ComObject Scripting.FileSystemObject
        function Get-PathKey([string] $Path) {
            $full = [IO.Path]::GetFullPath($Path.Replace('/', '\')).TrimEnd('\')
            if ($fso.FolderExists($full)) { $full = $fso.GetFolder($full).ShortPath.TrimEnd('\') }
            return $full
        }
        $dirKey = Get-PathKey $dir
        function Test-InstallPath([string] $Value) {
            foreach ($entry in ($Value -split ';')) {
                $expanded = [Environment]::ExpandEnvironmentVariables($entry.Trim().Trim('"').Trim())
                try {
                    if ($expanded -and [IO.Path]::IsPathRooted($expanded) -and (Get-PathKey $expanded) -ieq $dirKey) { return $true }
                } catch { }
            }
            return $false
        }
        $envKey = 'Environment'
        if ($env:THOTH_INSTALL_USER_ENV_KEY) { $envKey = $env:THOTH_INSTALL_USER_ENV_KEY -replace '^(HKCU|HKEY_CURRENT_USER)\\', '' }
        $key = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey($envKey, $true)
        if (-not $key) { throw "Cannot open HKCU\$envKey" }
        try {
            $userPath = $key.GetValue('Path', $null, [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames)
            if (-not (Test-InstallPath $userPath) -and -not (Test-InstallPath $env:Path)) {
                $newPath = $dir
                if ($userPath) { $newPath = "$userPath;$dir" }
                $key.SetValue('Path', $newPath, [Microsoft.Win32.RegistryValueKind]::ExpandString)
                try {
                    Add-Type -Namespace ThothInstall -Name NativeMethods -MemberDefinition '[DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern IntPtr SendMessageTimeout(IntPtr hWnd, uint msg, UIntPtr wParam, string lParam, uint flags, uint timeout, out UIntPtr result);'
                    $result = [UIntPtr]::Zero
                    $null = [ThothInstall.NativeMethods]::SendMessageTimeout([IntPtr]0xffff, 0x1a, [UIntPtr]::Zero, 'Environment', 2, 5000, [ref]$result)
                } catch { Write-Output 'Could not announce the PATH change; sign out and back in if new terminals do not see it.' }
                $env:Path = $env:Path.TrimEnd(';') + ';' + $dir
                Write-Output 'PATH updated; new terminals will pick up the change.'
            }
        } finally { $key.Close() }
        if ($env:THOTH_INSTALL_NO_SETUP -eq '1' -or [Console]::IsInputRedirected -or [Console]::IsOutputRedirected) {
            Write-Output 'Run later: thoth setup'
            if ($env:THOTH_HOME) { Write-Output "Keep THOTH_HOME set to $env:THOTH_HOME when running thoth setup." }
        } else {
            try {
                & $target setup
                if ($LASTEXITCODE -ne 0) { Write-Output 'Setup still has failing items; rerun thoth setup' }
            } catch { Write-Output 'Setup still has failing items; rerun thoth setup' }
        }
    } finally {
        if (Test-Path -LiteralPath $tmp) { Remove-Item -LiteralPath $tmp -Recurse -Force }
    }
}
