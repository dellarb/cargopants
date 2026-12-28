# Install the Cargo Pants CLI for the current user (Windows x64 and ARM64).
# A template: scripts/package-cli.sh fills in the release tag, version and checksums of one release.
& {
    $ErrorActionPreference = 'Stop'
    $version = '@VERSION@'
    # A mirror or downloaded copy is safe to use: the checksums below still apply.
    $base = if ($env:CARGOPANTS_BASE_URL) { $env:CARGOPANTS_BASE_URL } else { "https://github.com/dellarb/cargopants/releases/download/@TAG@" }
    $dir = if ($env:CARGOPANTS_INSTALL_DIR) { $env:CARGOPANTS_INSTALL_DIR } else { Join-Path $env:LOCALAPPDATA 'Programs\cargopants' }

    # The registry names the real processor even from an emulated shell.
    $cpu = (Get-ItemProperty 'HKLM:\SYSTEM\CurrentControlSet\Control\Session Manager\Environment' -ErrorAction SilentlyContinue).PROCESSOR_ARCHITECTURE
    if (-not $cpu) { $cpu = $env:PROCESSOR_ARCHITECTURE }
    switch ($cpu) {
        'AMD64' { $arch = 'amd64'; $sum = '@SHA_windows-amd64@' }
        'ARM64' { $arch = 'arm64'; $sum = '@SHA_windows-arm64@' }
        default { throw "Unsupported processor '$cpu'." }
    }
    $asset = "cargopants-windows-$arch.exe"

    New-Item -ItemType Directory -Force $dir | Out-Null
    $tmp = Join-Path $dir ".download-$PID.exe"
    try {
        [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12
        (New-Object Net.WebClient).DownloadFile("$base/$asset", $tmp)
        if ((Get-FileHash -Algorithm SHA256 $tmp).Hash -ne $sum) { throw "Checksum mismatch for $asset. Nothing was installed." }
        $exe = Join-Path $dir 'cargopants.exe'
        Move-Item -Force $tmp $exe
    } finally {
        Remove-Item -Force -ErrorAction SilentlyContinue $tmp
    }
    Write-Host "Installed cargopants $version to $exe"

    # Add to the user PATH, keeping any %VARIABLE% entries unexpanded.
    if ($env:OS -eq 'Windows_NT') {
        $key = Get-Item 'HKCU:\Environment'
        $path = [string]$key.GetValue('Path', '', 'DoNotExpandEnvironmentNames')
        if (($path -split ';') -notcontains $dir) {
            Set-ItemProperty 'HKCU:\Environment' Path ((@($path.TrimEnd(';'), $dir) | Where-Object { $_ }) -join ';') -Type ExpandString
            # Setting any variable tells Explorer to reload the environment.
            [Environment]::SetEnvironmentVariable('CARGOPANTS_PATH_REFRESH', '1', 'User')
            [Environment]::SetEnvironmentVariable('CARGOPANTS_PATH_REFRESH', $null, 'User')
        }
        if (($env:Path -split ';') -notcontains $dir) { $env:Path = "$env:Path;$dir" }
    }
}
