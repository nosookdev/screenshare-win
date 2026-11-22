$ErrorActionPreference = 'Stop'
Set-Location $PSScriptRoot
# Synthetic peer only; never asks for real Mac credentials.
$listener = [System.Net.Sockets.TcpListener]::new([System.Net.IPAddress]::Loopback,15999)
try { $listener.Start() } finally { $listener.Stop() }
$out = Join-Path $PSScriptRoot ('results-' + (Get-Date -Format 'yyyyMMdd-HHmmss'))
New-Item -ItemType Directory $out | Out-Null
$server = Start-Process -FilePath (Join-Path $PSScriptRoot 'MockServer.exe') -ArgumentList '15999 960 600 ard' -PassThru -RedirectStandardOutput (Join-Path $out 'server.log') -RedirectStandardError (Join-Path $out 'server.err')
try {
    Start-Sleep -Seconds 1
    foreach ($mode in @('good','bad')) {
        $dir = Join-Path $out $mode
        New-Item -ItemType Directory $dir | Out-Null
        $flag = if ($mode -eq 'good') { '--verify-ui' } else { '--verify-ui-bad' }
        $app = Start-Process -FilePath (Join-Path $PSScriptRoot 'VerifyIntegratedApp.exe') -ArgumentList @($flag, ('"' + $dir + '"')) -PassThru
        try {
            $deadline = (Get-Date).AddSeconds(40)
            while (!(Test-Path (Join-Path $dir 'result.json')) -and (Get-Date) -lt $deadline) { Start-Sleep -Milliseconds 200 }
            $r = Get-Content -Raw (Join-Path $dir 'result.json') | ConvertFrom-Json
            if (!$r.passed) { throw "UI test failed: $mode" }
            if ($mode -eq 'good') {
                if (!$r.authenticated -or !$r.scaledFit -or !$r.observeMode -or !$r.fullscreenEntered -or !$r.fullscreenExited -or $r.remoteResize.width -ne 720 -or $r.remoteResize.height -ne 450 -or $r.authBackend -ne 'recovered-cpp/cng') { throw 'Incomplete good-path evidence' }
            } elseif (!$r.authenticationRejected) { throw 'Bad password was not rejected' }
        } finally {
            if (!$app.WaitForExit(5000)) { Stop-Process -Id $app.Id }
        }
    }
    $log = Get-Content -Raw (Join-Path $out 'server.log')
    $segments = $log -split 'QA:OBSERVE-BEGIN',2
    if ($segments.Count -ne 2) { throw 'Missing observe marker' }
    $between = ($segments[1] -split 'QA:OBSERVE-END',2)[0]
    # Server writes these Korean log labels; ASCII checks still verify key F12 and response JSON.
    if (($between -split '\r?\n').Count -gt 3) { throw 'Unexpected packets during observe mode' }
    Write-Host "PASS. Reports and app-rendered synthetic images: $out"
} finally {
    if (!$server.HasExited) { Stop-Process -Id $server.Id }
}
