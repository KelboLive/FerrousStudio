# Downloads and extracts the WebView2 SDK NuGet package used by the spike.
# The version is pinned to the Evergreen runtime installed on the build machine
# (Microsoft Edge WebView2 Runtime 158.0.4370.45).
$ErrorActionPreference = 'Stop'
$version = '1.0.4370.26'
$root = Split-Path -Parent $MyInvocation.MyCommand.Path
$nupkg = Join-Path $root "WebView2.$version.nupkg"

if (-not (Test-Path (Join-Path $root 'sdk\build\native\include\WebView2.h'))) {
    Invoke-WebRequest -UseBasicParsing `
        -Uri "https://api.nuget.org/v3-flatcontainer/microsoft.web.webview2/$version/microsoft.web.webview2.$version.nupkg" `
        -OutFile $nupkg
    Expand-Archive -Force $nupkg -DestinationPath (Join-Path $root 'sdk')
}
Write-Host "WebView2 SDK $version ready at $root\sdk"
