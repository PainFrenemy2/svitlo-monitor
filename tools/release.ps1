$ErrorActionPreference = "Stop"
$root = Split-Path $PSScriptRoot
$cargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $env:USERPROFILE ".cargo" }
$out = Join-Path $root "target\dist"
$flags = "'--remap-path-prefix=$cargoHome=cargo', '--remap-path-prefix=$root=svitlo'"

cargo build --release --manifest-path "$root\Cargo.toml" --target-dir $out --config "target.x86_64-pc-windows-msvc.rustflags=[$flags]"
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

$exe = Join-Path $out "release\SvitloMonitor.exe"
$text = [Text.Encoding]::GetEncoding(28591).GetString([IO.File]::ReadAllBytes($exe))
foreach ($path in $env:USERPROFILE, $cargoHome, $root) {
    if ($text.IndexOf($path, [StringComparison]::OrdinalIgnoreCase) -ge 0) { throw "The exe still holds the path $path" }
}

foreach ($name in "Svitlo-Setup.exe", "SvitloMonitor.exe") { Copy-Item $exe (Join-Path $out $name) -Force }
(Get-FileHash $exe -Algorithm SHA256).Hash.ToLower()
